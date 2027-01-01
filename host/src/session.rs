//! 연결 1개(세션)의 수명 관리.
//!
//! 스레드 구성
//! - 수신(현재 스레드): 입력 이벤트 주입, ACK/핑 처리
//! - 송신: 메시지 큐 → 암호화 → 소켓 (여러 메시지를 한 번에 write)
//! - 영상: 캡처 → 인코딩 (ACK 기반 흐름 제어로 지연 누적 방지, 비트레이트는 회선에 맞춘다)
//! - 소리: 캡처 → Opus (audio.rs)
//! - 클립보드: 텍스트 동기화

use std::collections::VecDeque;
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use miles_common::{log, now_ms};
use miles_common::proto::{encode_video, ClientMsg, HostMsg, HOST_AUDIO};
use miles_common::secure::{Channel, SecureWriter};

use crate::cursor::CursorCache;
use crate::encoder::{EncodeSettings, RcMode, H264};
use crate::headless::Due;
use crate::hub::{Claim, Hub};
use crate::platform::capture::{self, Capturer, Monitor, ANY_SIZE, PACED};
use crate::platform::clipboard::Inbox;
use crate::platform::input::Injector;
use crate::platform::sys;
use crate::rate::{Bitrate, Stalls};
use crate::report::Report;
use crate::size::{Downscale, Want};
use crate::types::{really_extended, CaptureError, Mapping};

#[derive(Clone, Debug)]
pub struct HostSettings {
    pub monitor: usize,
    pub encode: EncodeSettings,
    pub downscale: Downscale,
    pub clipboard: bool,
    /// 소리 품질(kbps). None = 소리를 보내지 않음
    pub audio_kbps: Option<u32>,
    pub max_inflight: usize,
    pub host_name: String,
}

impl HostSettings {
    /// 화면 크기가 `screen` 인 기기에 화면을 어떻게 보낼지
    fn want(&self, screen: (u16, u16)) -> Want {
        Want { fps: self.encode.fps, downscale: self.downscale, screen }
    }
}

/// 화면을 보낼 수 없을 때 기기에 보내는 안내 (client/src/i18n.rs 와 panel/src/ui.html 에서 번역)
const PLUGGING_IN: &str = "모니터가 꺼져 있거나 연결되어 있지 않아서 가상 모니터를 켜는 중입니다";
const NO_MONITOR: &str = "모니터가 꺼져 있거나 연결되어 있지 않아서 화면을 보낼 수 없습니다 · 모니터를 켜면 이어집니다";

/// 보내기 큐에 쌓아 둘 소리 패킷 수 (20ms 단위, 0.5초)
const MAX_AUDIO_QUEUED: usize = 25;

/// 세션 스레드들이 공유하는 상태.
pub struct Shared {
    pub stop: AtomicBool,
    /// 접속한 기기 주소
    pub peer: SocketAddr,
    /// 제어를 시작한 시각 (유닉스 ms)
    pub since_ms: AtomicU64,
    /// 보낸 영상 프레임 수 / 바이트 수 (대시보드 표시용)
    pub frames: AtomicU64,
    pub bytes: AtomicU64,
    /// 전송 해상도
    pub size: Mutex<(u32, u32)>,
    /// 마지막으로 기기에서 메시지를 받은 시각 (유닉스 ms). 정상 연결은 2초마다 핑이 온다
    pub last_rx: AtomicU64,
    /// 기기가 지금 소리를 받겠다고 함 (핑에 실려 온다)
    pub audio_on: AtomicBool,
    /// 기기의 화면 크기 (핑에 실려 온다. 알려 주지 않는 기기면 (0, 0), 첫 핑이 오기 전에는 None)
    screen: Mutex<Option<(u16, u16)>>,
    /// 보내기 큐에 쌓여 있는 소리 패킷 수
    audio_queued: AtomicUsize,
    tx: Sender<Vec<u8>>,
    control: TcpStream,
    /// 보냈지만 아직 ACK 가 오지 않은 프레임 (번호, 보낸 시각, 바이트 수)
    inflight: Mutex<VecDeque<(u32, Instant, usize)>>,
    /// ACK 가 왔거나 세션이 끝났음을 영상 스레드에 알린다
    acked: Condvar,
    /// 회선에 맞춘 비트레이트 (화질을 고정하는 설정이면 None)
    rate: Mutex<Option<Bitrate>>,
    want_key: AtomicBool,
    next_monitor: AtomicBool,
    mapping: Mutex<Option<Mapping>>,
    pub(crate) rtt_ms: Mutex<f64>,
    /// 지난번 로그 뒤로 온 응답들이 걸린 시간 (ms)
    answers: Mutex<Vec<f64>>,
}

impl Shared {
    fn new(peer: SocketAddr, tx: Sender<Vec<u8>>, control: TcpStream) -> Arc<Shared> {
        Arc::new(Shared {
            stop: AtomicBool::new(false),
            peer,
            since_ms: AtomicU64::new(now_ms()),
            frames: AtomicU64::new(0),
            bytes: AtomicU64::new(0),
            size: Mutex::new((0, 0)),
            last_rx: AtomicU64::new(now_ms()),
            audio_on: AtomicBool::new(false),
            screen: Mutex::new(None),
            audio_queued: AtomicUsize::new(0),
            tx,
            control,
            inflight: Mutex::new(VecDeque::new()),
            acked: Condvar::new(),
            rate: Mutex::new(None),
            want_key: AtomicBool::new(true),
            next_monitor: AtomicBool::new(false),
            mapping: Mutex::new(None),
            rtt_ms: Mutex::new(0.0),
            answers: Mutex::new(Vec::new()),
        })
    }

    /// 테스트용: 네트워크 없이 세션 상태만 만든다 (아무것도 받은 적 없는 연결)
    #[cfg(test)]
    pub fn for_test(peer: SocketAddr) -> Arc<Shared> {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let control = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        let sh = Shared::new(peer, mpsc::channel().0, control);
        sh.last_rx.store(0, Ordering::Relaxed);
        sh
    }

    /// 핑에 실려 온 기기의 상태를 적어 두고, 보낼 답을 돌려준다
    fn pong(&self, t: u64, audio: bool, screen: (u16, u16)) -> Vec<u8> {
        self.audio_on.store(audio, Ordering::Relaxed);
        *self.screen.lock().unwrap() = Some(screen);
        HostMsg::Pong { t }.encode()
    }

    /// 기기의 화면 크기. 모르면 (0, 0)
    pub fn screen(&self) -> (u16, u16) {
        self.screen.lock().unwrap().unwrap_or_default()
    }

    /// 회선에 맞춘 비트레이트 (화질을 고정하는 설정이면 None)
    fn kbps(&self) -> Option<u32> {
        self.rate.lock().unwrap().as_ref().map(Bitrate::kbps)
    }

    /// 응답을 기다리지 않고 보낼 프레임 수: 설정한 수, 회선이 멀면 그 거리에 맞는 수
    fn window(&self, setting: usize) -> usize {
        self.rate.lock().unwrap().as_ref().map_or(setting, |r| r.window(setting))
    }

    /// 지난번에 물은 뒤로 회선이 어땠는지: 응답에 걸린 시간들(ms)과 멈춰 있던 시간
    fn take_answers(&self) -> (Vec<f64>, Stalls) {
        let stalls = self.rate.lock().unwrap().as_mut().map(Bitrate::take_stalls).unwrap_or_default();
        (std::mem::take(&mut *self.answers.lock().unwrap()), stalls)
    }

    fn send(&self, msg: Vec<u8>) {
        let _ = self.tx.send(msg);
    }

    /// 소리 메시지를 보낸다. 회선이 막혀 이미 0.5초 넘게 밀려 있으면 버린다.
    /// `end` = 소리가 끝났다는 알림: 버리면 기기가 계속 다음 소리를 기다리므로 항상 보낸다
    pub fn send_audio(&self, msg: Vec<u8>, end: bool) {
        if end || self.audio_queued.load(Ordering::Relaxed) < MAX_AUDIO_QUEUED {
            self.audio_queued.fetch_add(1, Ordering::Relaxed);
            self.send(msg);
        }
    }

    /// 기기에서 아무것도 받지 못한 시간
    pub fn idle_ms(&self) -> u64 {
        now_ms().saturating_sub(self.last_rx.load(Ordering::Relaxed))
    }

    pub fn shutdown(&self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = self.control.shutdown(Shutdown::Both);
        self.acked.notify_all();
    }

    /// ACK 가 오지 않는 프레임은 3초 후 포기한다 (파이프라인이 멈추지 않도록)
    fn drop_lost(q: &mut VecDeque<(u32, Instant, usize)>) {
        while q.front().is_some_and(|(_, t, _)| t.elapsed() > Duration::from_secs(3)) {
            q.pop_front();
        }
    }

    /// 새 프레임을 보내도 될 때까지 최대 `timeout` 동안 기다린다. ACK 가 오면 바로 깨어난다.
    /// `setting` = 설정한, 응답을 기다리지 않고 보낼 프레임 수. 반환: 지금 보내도 되는지
    fn wait_for_ack(&self, setting: usize, timeout: Duration) -> bool {
        let start = Instant::now();
        // 보내도 되는 수는 ACK 가 올 때마다 달라질 수 있다
        let full = |q: &mut VecDeque<_>| {
            Self::drop_lost(q);
            q.len() >= self.window(setting)
        };
        let q = self.inflight.lock().unwrap();
        let (mut q, _) =
            self.acked.wait_timeout_while(q, timeout, |q| full(q) && !self.stop.load(Ordering::Relaxed)).unwrap();
        let ready = !full(&mut q);
        if let Some(rate) = self.rate.lock().unwrap().as_mut().filter(|_| !timeout.is_zero()) {
            rate.waited(start.elapsed());
        }
        ready
    }

    fn push_inflight(&self, seq: u32, bytes: usize) {
        let mut q = self.inflight.lock().unwrap();
        if q.is_empty() {
            if let Some(rate) = self.rate.lock().unwrap().as_mut() {
                rate.drained();
            }
        }
        q.push_back((seq, Instant::now(), bytes));
    }

    fn ack(&self, seq: u32) {
        let now = Instant::now();
        let mut q = self.inflight.lock().unwrap();
        while let Some(&(s, sent, bytes)) = q.front() {
            if s.wrapping_sub(seq) as i32 <= 0 {
                q.pop_front();
                if s == seq {
                    let ms = now.saturating_duration_since(sent).as_secs_f64() * 1000.0;
                    let mut r = self.rtt_ms.lock().unwrap();
                    *r = if *r == 0.0 { ms } else { *r * 0.9 + ms * 0.1 };
                    self.answers.lock().unwrap().push(ms);
                    if let Some(rate) = self.rate.lock().unwrap().as_mut() {
                        rate.acked(sent, bytes, now);
                    }
                }
            } else {
                break;
            }
        }
        drop(q);
        self.acked.notify_all();
    }
}

/// 인증된 연결로 세션을 실행. 연결이 끝날 때까지 반환하지 않는다.
///
/// 다른 기기가 제어 중이면 그 연결이 끝날 때까지 대기한다 (hub.rs 참고).
pub fn run(ch: Channel, peer: SocketAddr, settings: HostSettings, hub: &Arc<Hub>) {
    let (tx, rx) = mpsc::channel::<Vec<u8>>();
    let control = match ch.control.try_clone() {
        Ok(c) => c,
        Err(_) => return,
    };
    let sh = Shared::new(peer, tx.clone(), control);

    let Channel { mut reader, mut writer, control: _ } = ch;

    // 제어권 얻기: 다른 기기가 사용 중이거나, 이 기기에서 다른 기기로의 연결 창이 열려 있으면
    // 핑에 응답하며 기다린다 (서로를 동시에 제어하면 화면이 끝없이 겹치므로)
    let mut waited = false;
    let mut from_mac = None;
    let mut last_reason: Option<(bool, Option<SocketAddr>)> = None;
    loop {
        if hub.disabled.load(Ordering::Relaxed) {
            hub.leave_waiting(peer);
            return;
        }
        let local_busy = hub.local_client_busy();
        let claim = if local_busy { Claim::Busy } else { hub.claim(&sh) };
        match claim {
            Claim::Granted(old) => {
                if let Some(old) = old {
                    hub.event("replace", format!("같은 기기({})의 재접속: 이전 연결을 대신합니다", peer.ip()));
                    old.shutdown();
                }
                break;
            }
            Claim::Busy => {
                waited = true;
                // 대기 이유가 바뀔 때만 안내를 다시 보낸다 (기기 이름 조회는 tailscale 실행이 필요해서)
                let holder = if local_busy { None } else { hub.holder() };
                let reason = (local_busy, holder);
                if last_reason != Some(reason) {
                    last_reason = Some(reason);
                    let (text, why) = if local_busy {
                        (
                            "이 기기는 지금 다른 기기에 연결해 사용 중입니다 · 그쪽 연결 창을 닫으면 자동으로 연결됩니다".to_string(),
                            "이 기기에서 다른 기기에 연결 중".to_string(),
                        )
                    } else if holder.is_some_and(|h| h.ip() == peer.ip()) {
                        (
                            "이 기기의 다른 Miles Desktop 창이 이미 연결되어 있습니다 · 그 창을 닫으면 자동으로 연결됩니다".to_string(),
                            "같은 기기의 다른 창이 사용 중".to_string(),
                        )
                    } else {
                        let who = holder.map(|p| crate::hub::device_name(p.ip())).unwrap_or_else(|| "다른 기기".into());
                        let addr = holder.map(|p| p.ip().to_string()).unwrap_or_default();
                        (
                            format!("다른 기기({who})가 사용 중입니다 · 사용이 끝나면 자동으로 연결됩니다"),
                            format!("현재 {addr}에서 사용 중"),
                        )
                    };
                    hub.event("wait", format!("대기: {} — {why}", peer.ip()));
                    if writer.send(&HostMsg::Status { text }.encode()).is_err() {
                        hub.leave_waiting(peer);
                        return;
                    }
                }
                // 클라이언트는 2초마다 핑을 보낸다. 응답이 없으면 연결이 끊긴 것
                let ok = match reader.recv() {
                    Ok(raw) => {
                        // 오래 기다린 뒤 차례가 왔을 때 '응답 없는 연결'로 보이지 않도록
                        sh.last_rx.store(now_ms(), Ordering::Relaxed);
                        match ClientMsg::decode(&raw) {
                            Ok(ClientMsg::Ping { t, audio, screen, mac }) => {
                                from_mac = Some(mac);
                                writer.send(&sh.pong(t, audio, screen)).is_ok()
                            }
                            Ok(_) => true,
                            Err(_) => false,
                        }
                    }
                    Err(_) => false,
                };
                if !ok {
                    hub.leave_waiting(peer);
                    hub.event("leave", format!("대기 중이던 {} 의 연결이 끊겼습니다", peer.ip()));
                    return;
                }
            }
        }
    }
    // 제어권을 받는 순간에 '끄기'를 누르면 끄는 쪽이 이 연결을 못 보고 지나칠 수 있으므로 한 번 더 확인한다
    if hub.disabled.load(Ordering::SeqCst)
        || (waited && writer.send(&HostMsg::Status { text: String::new() }.encode()).is_err())
    {
        hub.release(&sh);
        return;
    }
    sh.since_ms.store(now_ms(), Ordering::Relaxed);
    hub.event("connect", format!("연결됨: {} — 제어 시작", peer.ip()));

    let writer_thread = {
        let sh = sh.clone();
        std::thread::Builder::new().name("writer".into()).spawn(move || writer_loop(writer, rx, sh)).unwrap()
    };
    let video_thread = {
        let (sh, settings, hub) = (sh.clone(), settings.clone(), hub.clone());
        std::thread::Builder::new().name("video".into()).spawn(move || video_loop(sh, settings, hub)).unwrap()
    };
    let audio_thread = settings.audio_kbps.map(|kbps| {
        let sh = sh.clone();
        std::thread::Builder::new().name("audio".into()).spawn(move || crate::audio::run(sh, kbps)).unwrap()
    });
    let clip = settings.clipboard.then(|| {
        let inbox = Arc::new(Inbox::new());
        let stop = Arc::new(AtomicBool::new(false));
        let (out, inbox2, stop2) = (tx.clone(), inbox.clone(), stop.clone());
        let thread = std::thread::Builder::new()
            .name("clipboard".into())
            .spawn(move || crate::platform::clipboard::run(out, inbox2, stop2))
            .unwrap();
        (thread, inbox, stop)
    });
    drop(tx);

    sys::boost_thread();
    let mut inj = Injector::default();
    if let Some(mac) = from_mac {
        inj.set_client_mac(mac);
    }
    let end_reason = loop {
        let msg = match reader.recv() {
            Ok(m) => m,
            Err(e) => break friendly_reason(&e, &sh),
        };
        sh.last_rx.store(now_ms(), Ordering::Relaxed);
        if sh.stop.load(Ordering::Relaxed) {
            break "다른 연결로 대체됨".to_string();
        }
        let msg = match ClientMsg::decode(&msg) {
            Ok(m) => m,
            Err(e) => break format!("{e}"),
        };
        match msg {
            ClientMsg::MouseMove { x, y } => {
                let map = *sh.mapping.lock().unwrap();
                if let Some(map) = map {
                    inj.mouse_move(&map, x, y);
                }
            }
            ClientMsg::MouseButton { button, down } => inj.mouse_button(button, down),
            ClientMsg::Wheel { dx, dy } => inj.wheel(dx, dy),
            ClientMsg::Key { scancode, extended, down } => {
                inj.key(scancode, really_extended(scancode, extended), down)
            }
            ClientMsg::VirtualKey { vk, down } => inj.virtual_key(vk, down),
            ClientMsg::ReleaseAll => inj.release_all(),
            ClientMsg::CapsLock { on } => inj.caps_lock(on),
            ClientMsg::FrameAck { seq } => sh.ack(seq),
            ClientMsg::RequestKeyframe => sh.want_key.store(true, Ordering::Relaxed),
            ClientMsg::Clipboard { text } => {
                if let Some((_, inbox, _)) = &clip {
                    inbox.put(text);
                }
            }
            ClientMsg::NextMonitor => sh.next_monitor.store(true, Ordering::Relaxed),
            ClientMsg::Ping { t, audio, screen, mac } => {
                inj.set_client_mac(mac);
                sh.send(sh.pong(t, audio, screen));
            }
        }
    };
    inj.release_all();
    sh.shutdown();
    let _ = writer_thread.join();
    let _ = video_thread.join();
    if let Some(h) = audio_thread {
        let _ = h.join();
    }
    if let Some((h, inbox, stop)) = clip {
        stop.store(true, Ordering::Relaxed);
        inbox.wake();
        let _ = h.join();
    }
    hub.release(&sh);
    let rtt = *sh.rtt_ms.lock().unwrap();
    hub.event(
        "disconnect",
        format!("연결 종료: {} ({end_reason}) · 평균 프레임 왕복 {rtt:.0}ms", peer.ip()),
    );
}

/// 연결이 끝난 이유를 알아보기 쉽게
fn friendly_reason(e: &std::io::Error, sh: &Shared) -> String {
    use std::io::ErrorKind::*;
    if sh.stop.load(Ordering::Relaxed) {
        return "호스트에서 연결을 끊음".into();
    }
    match e.kind() {
        UnexpectedEof | ConnectionReset | ConnectionAborted => "상대 기기가 연결을 끊음".into(),
        TimedOut | WouldBlock => "응답 없음 (네트워크 끊김)".into(),
        _ => e.to_string(),
    }
}

fn writer_loop(mut w: SecureWriter, rx: Receiver<Vec<u8>>, sh: Arc<Shared>) {
    let queue = |w: &mut SecureWriter, m: &[u8]| {
        if m.first() == Some(&HOST_AUDIO) {
            sh.audio_queued.fetch_sub(1, Ordering::Relaxed);
        }
        w.queue(m).is_ok()
    };
    loop {
        match rx.recv_timeout(Duration::from_millis(300)) {
            Ok(m) => {
                let mut ok = queue(&mut w, &m);
                while ok {
                    match rx.try_recv() {
                        Ok(m) => ok = queue(&mut w, &m),
                        Err(_) => break,
                    }
                }
                if !ok || w.flush().is_err() {
                    break;
                }
            }
            Err(RecvTimeoutError::Timeout) => {
                if sh.stop.load(Ordering::Relaxed) {
                    break;
                }
            }
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    sh.shutdown();
}

struct Pipeline {
    cap: Capturer,
    want: Want,
    enc: Option<H264>,
}

impl Pipeline {
    /// 기기의 화면이 달라져서 다른 크기로 보내야 하는지
    fn outdated(&self, sh: &Shared) -> bool {
        let frame = |want: Want| want.frame(self.cap.shown(), ANY_SIZE);
        frame(self.want) != frame(Want { screen: sh.screen(), ..self.want })
    }
}

/// 보여 줄 모니터와 그 해상도
struct Target {
    index: usize,
    /// 다음에 화면을 열 때 이 이름의 모니터를 고른다 (없으면 주 모니터)
    pick: Option<String>,
    /// 해상도를 맞춰 본 모니터와 기기의 화면 크기. 같은 조합은 한 번만 맞춘다
    /// (연결 중에 사용자가 해상도를 직접 바꾸면 그대로 두도록)
    fitted: Option<(usize, (u16, u16))>,
    /// 해상도나 모니터를 바꾼 시각
    changed_at: Option<Instant>,
}

impl Target {
    fn new(index: usize, pick: Option<String>) -> Target {
        Target { index, pick, fitted: None, changed_at: None }
    }

    /// 해상도를 맞출 기기의 화면 크기. 맞추지 않으면 (0, 0)
    fn screen(sh: &Shared, settings: &HostSettings, hub: &Hub) -> (u16, u16) {
        // 늘 절반으로 줄여 보내는 설정이면 해상도를 낮춰도 또렷해지지 않는다
        if settings.downscale == Downscale::Half || !hub.auto_resolution.load(Ordering::Relaxed) {
            return (0, 0);
        }
        sh.screen()
    }

    /// 모니터를 고르고, 필요하면 해상도를 기기에 맞춘다
    fn monitors(&mut self, sh: &Shared, settings: &HostSettings, hub: &Hub) -> Result<Vec<Monitor>, String> {
        let list = || match capture::enumerate_monitors() {
            Ok(l) if l.is_empty() => Err(NO_MONITOR.to_string()),
            Ok(l) => Ok(l),
            Err(e) => Err(format!("모니터 열거 실패: {e}")),
        };
        let monitors = list()?;
        if let Some(name) = self.pick.take() {
            self.index = monitors.iter().position(|m| m.key() == name).unwrap_or(0);
        }
        if self.index >= monitors.len() {
            self.index = 0;
        }
        let screen = Self::screen(sh, settings, hub);
        if self.fitted == Some((self.index, screen)) {
            return Ok(monitors);
        }
        self.fitted = Some((self.index, screen));
        let want = settings.want(screen);
        let as_is = |w: u32, h: u32| want.frame((w, h), ANY_SIZE) == (w & !1, h & !1);
        let key = monitors[self.index].key();
        if !hub.fit_resolution(sh, &key, screen, as_is) {
            return Ok(monitors);
        }
        self.changed_at = Some(Instant::now());
        let monitors = list()?;
        self.index = monitors.iter().position(|m| m.key() == key).unwrap_or(0);
        self.fitted = Some((self.index, screen));
        Ok(monitors)
    }

    /// 해상도나 모니터를 바꾼 직후인지: 화면이 자리를 잡는 동안에는 캡처가 잠깐 실패할 수 있다
    fn settling(&self) -> bool {
        self.changed_at.is_some_and(|t| t.elapsed() < Duration::from_secs(4))
    }
}

fn open_pipeline(
    sh: &Shared,
    settings: &HostSettings,
    hub: &Hub,
    target: &mut Target,
    rare: &mut RareLog,
) -> Result<Pipeline, String> {
    let monitors = target.monitors(sh, settings, hub)?;
    let mon = &monitors[target.index];
    let want = settings.want(sh.screen());
    let cap = capture::open(mon, &want).map_err(|e| format!("화면 캡처 시작 실패 ({}): {e}", mon.name))?;
    let (w, h) = cap.size();
    let shown = cap.shown();
    *sh.size.lock().unwrap() = (w, h);
    *sh.mapping.lock().unwrap() =
        Some(Mapping { frame: (w, h), shown, monitor: mon.rect, virt: capture::virtual_desktop(&monitors) });
    rare.log(format!(
        "캡처 시작: 모니터 {}/{} {} {}x{}{}",
        target.index + 1,
        monitors.len(),
        mon.name,
        shown.0,
        shown.1,
        if (w, h) != shown { format!(" → {w}x{h} 로 축소") } else { String::new() }
    ));
    sh.send(
        HostMsg::Hello {
            width: w as u16,
            height: h as u16,
            monitor: target.index as u8,
            monitor_count: monitors.len() as u8,
            host_name: settings.host_name.clone(),
        }
        .encode(),
    );
    Ok(Pipeline { cap, want, enc: None })
}

/// 프레임 간격 맞추기: 최대 `fps` 를 지키면서, 조금 늦게 깨어나도 평균 속도가 떨어지지 않게 한다.
struct Pacer {
    interval: Duration,
    /// 다음 프레임을 보내도 되는 시각
    next: Instant,
}

impl Pacer {
    fn new(fps: u32, now: Instant) -> Pacer {
        Pacer { interval: Duration::from_secs_f64(1.0 / fps.clamp(1, 240) as f64), next: now }
    }

    /// 다음 프레임까지 남은 시간
    fn wait(&self, now: Instant) -> Duration {
        self.next.saturating_duration_since(now)
    }

    /// 다음 프레임을 보내도 되는 시각까지 잠든다
    fn sleep(&self) {
        let wait = self.wait(Instant::now());
        if !wait.is_zero() {
            std::thread::sleep(wait);
        }
    }

    /// `now` 에 프레임을 보냈다
    fn sent(&mut self, now: Instant) {
        // 조금 늦은 만큼은 다음 간격에서 줄이고, 한 간격 넘게 쉬었으면(정지 화면) 지금부터 새로 센다
        self.next = if now < self.next + self.interval { self.next + self.interval } else { now + self.interval };
    }
}

/// 같은 일이 되풀이될 때 로그가 넘치지 않도록 같은 글은 1분에 한 번만 적는다.
#[derive(Default)]
struct RareLog {
    recent: Vec<(String, Instant)>,
}

impl RareLog {
    fn is_new(&mut self, text: &str, now: Instant) -> bool {
        self.recent.retain(|(_, at)| now.duration_since(*at) < Duration::from_secs(60));
        if self.recent.iter().any(|(t, _)| t == text) {
            return false;
        }
        self.recent.push((text.to_string(), now));
        true
    }

    fn log(&mut self, text: String) {
        if self.is_new(&text, Instant::now()) {
            log!("{text}");
        }
    }
}

/// 화면 대신 기기에 보여 주는 안내
struct Notice<'a> {
    sh: &'a Shared,
    shown: Option<String>,
}

impl Notice<'_> {
    fn show(&mut self, text: &str) {
        if self.shown.as_deref() != Some(text) {
            log!("{text}");
            self.sh.send(HostMsg::Status { text: text.into() }.encode());
            self.shown = Some(text.into());
        }
    }

    fn clear(&mut self) {
        if self.shown.take().is_some() {
            self.sh.send(HostMsg::Status { text: String::new() }.encode());
        }
    }
}

/// 화면이 멈춘 뒤 더 또렷하게 다듬어 보낼 프레임 수. 비트레이트를 낮췄으면 한 장에 담기는 것이 적으므로 더 여러 번 보낸다
fn refine_frames(kbps: u32, max_kbps: u32) -> u32 {
    (2 * max_kbps / kbps.max(1)).clamp(2, 10)
}

fn video_loop(sh: Arc<Shared>, settings: HostSettings, hub: Arc<Hub>) {
    sys::boost_thread();
    // 연결 중에는 절전/화면 꺼짐(→ 잠금화면) 방지. 이미 꺼져 있는 화면은 켠다
    let _awake = sys::KeepAwake::new();
    /// 화면 변화를 기다리는 시간. 변화가 있으면 바로 깨어난다
    const IDLE_MS: u32 = 250;
    /// 다듬은 프레임이 이보다 작으면 더 다듬을 것이 거의 없다 (바이트)
    const TINY: usize = 500;
    let refine_delay = Duration::from_millis(90);
    let max_kbps = settings.encode.bitrate_kbps;
    let max_inflight = settings.max_inflight.max(1);
    let start = Instant::now();
    if settings.encode.rc != RcMode::Quality {
        *sh.rate.lock().unwrap() = Some(Bitrate::new(max_kbps, settings.encode.fps));
    }

    let mut target = Target::new(settings.monitor, hub.virtual_monitor());
    let mut pipe: Option<Pipeline> = None;
    let mut cursors = CursorCache::default();
    let mut cursor_visible: Option<bool> = None;
    let mut notice = Notice { sh: &sh, shown: None };
    let mut monitor_check = Instant::now();
    let mut reopened = false;
    let mut told = false;
    let mut rare = RareLog::default();
    let mut report = Report::new(start);
    let mut seq: u32 = 0;
    let mut pacer = Pacer::new(settings.encode.fps, Instant::now());
    let mut refine_left = 0u32;
    let mut refine_at = Instant::now();
    let mut buf = Vec::with_capacity(1 << 20);
    let mut frames = 0u64;
    let mut bytes = 0u64;

    // 기기의 화면 크기는 연결 직후의 첫 핑에 실려 온다. 잠깐 기다렸다가 크기를 맞춘 뒤에 첫 화면을 보낸다
    while (ANY_SIZE || hub.auto_resolution.load(Ordering::Relaxed))
        && sh.screen.lock().unwrap().is_none()
        && !sh.stop.load(Ordering::Relaxed)
        && start.elapsed() < Duration::from_millis(500)
    {
        std::thread::sleep(Duration::from_millis(5));
    }

    while !sh.stop.load(Ordering::Relaxed) {
        if sh.next_monitor.swap(false, Ordering::Relaxed) {
            target.index += 1;
            pipe = None;
        }
        // 모니터가 없어졌거나 돌아왔는지
        if Instant::now() >= monitor_check {
            let drawn = pipe.as_mut().and_then(|p| p.cap.draw_alone());
            let due = hub.monitor_due(drawn);
            match due {
                Due::PlugIn => {
                    notice.show(PLUGGING_IN);
                    hub.plug_in_monitor(&sh);
                }
                Due::Unplug => hub.unplug_monitor(),
                // 다시 열어 보고, 그래도 그림이 오지 않으면 알린다
                Due::Stuck if !reopened => pipe = None,
                Due::Stuck if !pipe.as_ref().is_some_and(|p| p.cap.has_image()) => {
                    notice.show(NO_MONITOR);
                    if !told {
                        hub.no_monitor();
                        told = true;
                    }
                }
                Due::Stuck | Due::Nothing => {}
            }
            if matches!(due, Due::PlugIn | Due::Unplug) {
                target = Target::new(settings.monitor, hub.virtual_monitor());
                target.changed_at = Some(Instant::now());
                pipe = None;
            }
            reopened = due == Due::Stuck;
            monitor_check = Instant::now() + Duration::from_secs(1);
        }
        // 기기의 창이 다른 모니터로 옮겨 갔거나 설정을 켜고 끔
        if target.fitted.is_some_and(|(_, screen)| screen != Target::screen(&sh, &settings, &hub))
            || pipe.as_ref().is_some_and(|p| p.outdated(&sh))
        {
            pipe = None;
        }
        if pipe.is_none() {
            match open_pipeline(&sh, &settings, &hub, &mut target, &mut rare) {
                Ok(p) => {
                    pipe = Some(p);
                    sh.want_key.store(true, Ordering::Relaxed);
                }
                Err(_) if target.settling() => {
                    std::thread::sleep(Duration::from_millis(200));
                    continue;
                }
                Err(e) => {
                    notice.show(&e);
                    std::thread::sleep(Duration::from_millis(500));
                    continue;
                }
            }
        }
        let p = pipe.as_mut().unwrap();

        // 지난 프레임 뒤로 최소 간격이 지날 때까지 잠든다. 그동안의 변경은 시스템이 모아 두었다가 한 번에 준다.
        // 시스템이 간격을 맞춰서 화면을 보내 주면 오는 대로 보낸다 (잠들었다가 조금만 늦게 깨어나도 한 장을 놓친다)
        if !PACED {
            pacer.sleep();
        }
        let now = Instant::now();
        let want = p.cap.has_image()
            && (p.cap.has_dirty() || sh.want_key.load(Ordering::Relaxed) || (refine_left > 0 && now >= refine_at));
        if want {
            // 보낼 것이 있는데 회선이 밀려 있으면 ACK 가 올 때까지 잠든다
            let ready = sh.wait_for_ack(max_inflight, Duration::from_millis(100));
            report.held(now.elapsed());
            if !ready {
                continue;
            }
        }
        let timeout = if want {
            0 // 기다리지 않고, 그동안 쌓인 변경까지 가져온다
        } else if refine_left > 0 && p.cap.has_image() {
            refine_at.saturating_duration_since(now).as_millis() as u32 + 1
        } else {
            IDLE_MS
        };

        let acquired = p.cap.acquire(timeout);
        if !want {
            report.idle(now.elapsed());
        }
        match acquired {
            Ok(Some(ev)) => {
                if ev.updates > 0 {
                    report.changed(ev.updates);
                    refine_left = refine_frames(sh.kbps().unwrap_or(max_kbps), max_kbps);
                    refine_at = Instant::now() + refine_delay;
                }
                if let Some(shape) = &ev.shape {
                    if let Some(m) = cursors.update(shape) {
                        sh.send(m);
                    }
                }
                if let Some((_, _, visible)) = ev.pointer {
                    if cursor_visible != Some(visible) {
                        cursor_visible = Some(visible);
                        sh.send(HostMsg::CursorVisible { visible }.encode());
                    }
                }
            }
            Ok(None) => {}
            Err(CaptureError::AccessLost) => {
                // UAC/잠금화면/해상도 변경: 잠시 후 다시 연결
                pipe = None;
                std::thread::sleep(Duration::from_millis(100));
                continue;
            }
            Err(CaptureError::Other(e)) => {
                rare.log(format!("캡처 오류: {e}"));
                pipe = None;
                std::thread::sleep(Duration::from_millis(300));
                continue;
            }
        }

        // 인코딩 여부 결정
        let now = Instant::now();
        if !p.cap.has_image() {
            continue;
        }
        notice.clear();
        if !sh.wait_for_ack(max_inflight, Duration::ZERO) {
            continue;
        }
        let dirty = p.cap.has_dirty();
        let refine = !dirty && refine_left > 0 && now >= refine_at;
        if !(dirty || refine || sh.want_key.load(Ordering::Relaxed)) {
            continue;
        }

        let kbps = sh.kbps().unwrap_or(max_kbps);
        if p.enc.is_none() {
            match H264::new(&EncodeSettings { bitrate_kbps: kbps, ..settings.encode }) {
                Ok(e) => p.enc = Some(e),
                Err(e) => {
                    rare.log(format!("인코더 생성 실패: {e}"));
                    std::thread::sleep(Duration::from_secs(1));
                    continue;
                }
            }
        }
        let picture = match p.cap.picture() {
            Ok(picture) => picture,
            Err(e) => {
                rare.log(format!("화면 읽기 실패: {e}"));
                pipe = None;
                std::thread::sleep(Duration::from_millis(300));
                continue;
            }
        };
        let enc = p.enc.as_mut().unwrap();
        enc.set_bitrate(kbps);
        let key = sh.want_key.swap(false, Ordering::Relaxed);
        let ts = start.elapsed().as_millis() as u64;
        let is_key = match enc.encode(picture, key, ts, &mut buf) {
            Ok(k) => k,
            Err(e) => {
                rare.log(format!("인코딩 실패: {e}"));
                p.enc = None;
                sh.want_key.store(true, Ordering::Relaxed);
                std::thread::sleep(Duration::from_millis(300));
                continue;
            }
        };
        let done = Instant::now();
        pacer.sent(now);
        if refine {
            refine_left -= 1;
            refine_at = now + refine_delay * 2;
            if buf.len() < TINY {
                refine_left = refine_left.min(1);
            }
        }
        if buf.is_empty() {
            // 인코더가 이번 프레임을 건너뛰었다: 바뀐 내용이 사라지지 않도록 다시 보낸다
            if key {
                sh.want_key.store(true, Ordering::Relaxed);
            }
            refine_left = refine_left.max(1);
            pacer.sleep();
            continue;
        }
        seq = seq.wrapping_add(1);
        frames += 1;
        bytes += buf.len() as u64;
        sh.frames.fetch_add(1, Ordering::Relaxed);
        sh.bytes.fetch_add(buf.len() as u64, Ordering::Relaxed);
        sh.push_inflight(seq, buf.len());
        let (w, h) = p.cap.size();
        sh.send(encode_video(seq, w as u16, h as u16, is_key, &buf));
        report.sent(done, buf.len(), is_key, done - now, kbps);
        if report.due(done) {
            let (answers, stalls) = sh.take_answers();
            log!("{}", report.line(done, answers, stalls));
        }
    }

    let secs = start.elapsed().as_secs_f64().max(0.001);
    log!(
        "영상 전송 통계: {frames} 프레임, 평균 {:.1} Mbps",
        bytes as f64 * 8.0 / secs / 1_000_000.0
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shared() -> Arc<Shared> {
        Shared::for_test("100.1.1.1:5000".parse().unwrap())
    }

    #[test]
    fn pacer_keeps_the_average_rate() {
        let t = Instant::now();
        let ms = |n: f64| t + Duration::from_secs_f64(n / 1000.0);
        let mut p = Pacer::new(50, t); // 20ms 간격
        assert_eq!(p.wait(t), Duration::ZERO);
        // 매번 1.5ms 늦게 깨어나도 10프레임에 200ms (간격이 늘어나지 않음)
        for i in 0..10 {
            let now = ms(i as f64 * 20.0 + 1.5);
            assert_eq!(p.wait(now), Duration::ZERO);
            p.sent(now);
            assert!((p.wait(now).as_secs_f64() * 1000.0 - 18.5).abs() < 0.01);
        }
        // 오래 쉰 뒤에는 밀린 프레임을 몰아서 보내지 않는다
        p.sent(ms(5000.0));
        assert_eq!(p.wait(ms(5000.0)), Duration::from_millis(20));
    }

    #[test]
    fn more_refining_at_a_low_bitrate() {
        assert_eq!(refine_frames(20_000, 20_000), 2);
        assert_eq!(refine_frames(5_000, 20_000), 8);
        assert_eq!(refine_frames(2_000, 20_000), 10);
        assert_eq!(refine_frames(500, 500), 2);
    }

    #[test]
    fn waits_for_ack_and_wakes_up_at_once() {
        let sh = shared();
        for seq in 1..=3 {
            sh.push_inflight(seq, 1000);
        }
        assert!(!sh.wait_for_ack(3, Duration::ZERO));
        let t = Instant::now();
        assert!(!sh.wait_for_ack(3, Duration::from_millis(30)));
        assert!(t.elapsed() >= Duration::from_millis(25));
        // 다른 스레드에서 ACK 가 오면 바로 깨어난다
        let other = sh.clone();
        let h = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            other.ack(1);
        });
        let t = Instant::now();
        assert!(sh.wait_for_ack(3, Duration::from_secs(5)));
        assert!(t.elapsed() < Duration::from_secs(1));
        h.join().unwrap();
        // 세션이 끝나도 바로 깨어난다
        sh.push_inflight(4, 1000);
        let other = sh.clone();
        let h = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            other.shutdown();
        });
        let t = Instant::now();
        sh.wait_for_ack(3, Duration::from_secs(5));
        assert!(t.elapsed() < Duration::from_secs(1));
        h.join().unwrap();
    }

    #[test]
    fn end_of_sound_is_never_dropped() {
        let sh = shared();
        for _ in 0..MAX_AUDIO_QUEUED + 10 {
            sh.send_audio(vec![HOST_AUDIO, 1], false);
        }
        assert_eq!(sh.audio_queued.load(Ordering::Relaxed), MAX_AUDIO_QUEUED);
        sh.send_audio(vec![HOST_AUDIO], true);
        assert_eq!(sh.audio_queued.load(Ordering::Relaxed), MAX_AUDIO_QUEUED + 1);
    }

    #[test]
    fn repeated_lines_are_logged_once_a_minute() {
        let t = Instant::now();
        let at = |s| t + Duration::from_secs(s);
        let mut r = RareLog::default();
        assert!(r.is_new("a", t));
        assert!(r.is_new("b", at(1)));
        assert!(!r.is_new("a", at(2))); // 번갈아 나와도 넘치지 않는다
        assert!(!r.is_new("b", at(59)));
        assert!(r.is_new("a", at(60)));
        assert!(!r.is_new("b", at(60)));
        assert!(r.is_new("b", at(61)));
        assert_eq!(r.recent.len(), 2);
    }
}
