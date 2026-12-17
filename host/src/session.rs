//! 연결 1개(세션)의 수명 관리.
//!
//! 스레드 구성
//! - 수신(현재 스레드): 입력 이벤트 주입, ACK/핑 처리
//! - 송신: 메시지 큐 → 암호화 → 소켓 (여러 메시지를 한 번에 write)
//! - 영상: 캡처 → 변환 → 인코딩 (ACK 기반 흐름 제어로 지연 누적 방지)
//! - 소리: 캡처 → Opus (audio.rs)
//! - 클립보드: 텍스트 동기화

use std::collections::VecDeque;
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use miles_common::log;
use miles_common::proto::{encode_video, ClientMsg, HostMsg, HOST_AUDIO};
use miles_common::secure::{Channel, SecureWriter};

use crate::hub::{now_ms, Claim, Hub};

use crate::convert::{self, Rect, I420};
use crate::cursor::CursorCache;
use crate::encoder::{EncodeSettings, H264};
use crate::platform::capture::{self, Capturer};
use crate::platform::input::Injector;
use crate::platform::sys;
use crate::types::{CaptureError, Dirty, IRect, Mapping};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Downscale {
    Auto,
    Off,
    Half,
}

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

/// 보내기 큐에 쌓아 둘 소리 패킷 수 (20ms 단위, 0.5초)
const MAX_AUDIO_QUEUED: usize = 25;

/// 세션 스레드들이 공유하는 상태.
pub struct Shared {
    pub stop: AtomicBool,
    /// 접속한 기기 주소
    pub peer: SocketAddr,
    /// 제어를 시작한 시각 (유닉스 ms)
    pub since_ms: u64,
    /// 보낸 영상 프레임 수 / 바이트 수 (대시보드 표시용)
    pub frames: AtomicU64,
    pub bytes: AtomicU64,
    /// 전송 해상도
    pub size: Mutex<(u32, u32)>,
    /// 마지막으로 기기에서 메시지를 받은 시각 (유닉스 ms). 정상 연결은 2초마다 핑이 온다
    pub last_rx: AtomicU64,
    /// 기기가 지금 소리를 받겠다고 함 (핑에 실려 온다)
    pub audio_on: AtomicBool,
    /// 보내기 큐에 쌓여 있는 소리 패킷 수
    audio_queued: AtomicUsize,
    tx: Sender<Vec<u8>>,
    control: TcpStream,
    inflight: Mutex<VecDeque<(u32, Instant)>>,
    want_key: AtomicBool,
    next_monitor: AtomicBool,
    mapping: Mutex<Option<Mapping>>,
    pub(crate) rtt_ms: Mutex<f64>,
}

impl Shared {
    /// 테스트용: 네트워크 없이 세션 상태만 만든다
    #[cfg(test)]
    pub fn for_test(peer: SocketAddr) -> Arc<Shared> {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let control = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        let (tx, _rx) = mpsc::channel();
        Arc::new(Shared {
            stop: AtomicBool::new(false),
            peer,
            since_ms: 0,
            frames: AtomicU64::new(0),
            bytes: AtomicU64::new(0),
            size: Mutex::new((0, 0)),
            last_rx: AtomicU64::new(0),
            audio_on: AtomicBool::new(false),
            audio_queued: AtomicUsize::new(0),
            tx,
            control,
            inflight: Mutex::new(VecDeque::new()),
            want_key: AtomicBool::new(false),
            next_monitor: AtomicBool::new(false),
            mapping: Mutex::new(None),
            rtt_ms: Mutex::new(0.0),
        })
    }

    fn send(&self, msg: Vec<u8>) {
        let _ = self.tx.send(msg);
    }

    /// 소리 메시지를 보낸다. 회선이 막혀 이미 0.5초 넘게 밀려 있으면 버린다
    pub fn send_audio(&self, msg: Vec<u8>) {
        if self.audio_queued.load(Ordering::Relaxed) < MAX_AUDIO_QUEUED {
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
    }

    fn inflight_len(&self) -> usize {
        let mut q = self.inflight.lock().unwrap();
        // ACK 가 오지 않는 프레임은 3초 후 포기 (파이프라인이 멈추지 않도록)
        while q.front().is_some_and(|(_, t)| t.elapsed() > Duration::from_secs(3)) {
            q.pop_front();
        }
        q.len()
    }

    fn push_inflight(&self, seq: u32) {
        self.inflight.lock().unwrap().push_back((seq, Instant::now()));
    }

    fn ack(&self, seq: u32) {
        let mut q = self.inflight.lock().unwrap();
        while let Some(&(s, t)) = q.front() {
            if s.wrapping_sub(seq) as i32 <= 0 {
                q.pop_front();
                if s == seq {
                    let ms = t.elapsed().as_secs_f64() * 1000.0;
                    let mut r = self.rtt_ms.lock().unwrap();
                    *r = if *r == 0.0 { ms } else { *r * 0.9 + ms * 0.1 };
                }
            } else {
                break;
            }
        }
    }
}

/// 인증된 연결로 세션을 실행. 연결이 끝날 때까지 반환하지 않는다.
///
/// 다른 기기가 제어 중이면 그 연결이 끝날 때까지 대기한다 (hub.rs 참고).
pub fn run(ch: Channel, peer: SocketAddr, settings: HostSettings, hub: &Hub) {
    let (tx, rx) = mpsc::channel::<Vec<u8>>();
    let control = match ch.control.try_clone() {
        Ok(c) => c,
        Err(_) => return,
    };
    let sh = Arc::new(Shared {
        stop: AtomicBool::new(false),
        peer,
        since_ms: now_ms(),
        frames: AtomicU64::new(0),
        bytes: AtomicU64::new(0),
        size: Mutex::new((0, 0)),
        last_rx: AtomicU64::new(now_ms()),
        audio_on: AtomicBool::new(false),
        audio_queued: AtomicUsize::new(0),
        tx: tx.clone(),
        control,
        inflight: Mutex::new(VecDeque::new()),
        want_key: AtomicBool::new(true),
        next_monitor: AtomicBool::new(false),
        mapping: Mutex::new(None),
        rtt_ms: Mutex::new(0.0),
    });

    let Channel { mut reader, mut writer, control: _ } = ch;

    // 제어권 얻기: 다른 기기가 사용 중이거나, 이 기기에서 다른 기기로의 연결 창이 열려 있으면
    // 핑에 응답하며 기다린다 (서로를 동시에 제어하면 화면이 끝없이 겹치므로)
    let mut waited = false;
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
                    Ok(raw) => match ClientMsg::decode(&raw) {
                        Ok(ClientMsg::Ping { t, audio }) => {
                            sh.audio_on.store(audio, Ordering::Relaxed);
                            writer.send(&HostMsg::Pong { t }.encode()).is_ok()
                        }
                        Ok(_) => true,
                        Err(_) => false,
                    },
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
    if waited && writer.send(&HostMsg::Status { text: String::new() }.encode()).is_err() {
        hub.release(&sh);
        return;
    }
    hub.event("connect", format!("연결됨: {} — 제어 시작", peer.ip()));

    let writer_thread = {
        let sh = sh.clone();
        std::thread::Builder::new().name("writer".into()).spawn(move || writer_loop(writer, rx, sh)).unwrap()
    };
    let video_thread = {
        let sh = sh.clone();
        let settings = settings.clone();
        std::thread::Builder::new().name("video".into()).spawn(move || video_loop(sh, settings)).unwrap()
    };
    let audio_thread = settings.audio_kbps.map(|kbps| {
        let sh = sh.clone();
        std::thread::Builder::new().name("audio".into()).spawn(move || crate::audio::run(sh, kbps)).unwrap()
    });
    let (clip_tx, clip_rx) = mpsc::channel::<String>();
    let clip_thread = if settings.clipboard {
        let sh = sh.clone();
        let out = tx.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let stop2 = stop.clone();
        let handle = std::thread::Builder::new()
            .name("clipboard".into())
            .spawn(move || crate::platform::clipboard::run(out, clip_rx, stop2))
            .unwrap();
        Some((handle, stop, sh))
    } else {
        None
    };
    drop(tx);

    sys::boost_thread();
    let mut inj = Injector::default();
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
            ClientMsg::Key { scancode, extended, down } => inj.key(scancode, extended, down),
            ClientMsg::VirtualKey { vk, down } => inj.virtual_key(vk, down),
            ClientMsg::ReleaseAll => inj.release_all(),
            ClientMsg::CapsLock { on } => inj.caps_lock(on),
            ClientMsg::FrameAck { seq } => sh.ack(seq),
            ClientMsg::RequestKeyframe => sh.want_key.store(true, Ordering::Relaxed),
            ClientMsg::Clipboard { text } => {
                let _ = clip_tx.send(text);
            }
            ClientMsg::NextMonitor => sh.next_monitor.store(true, Ordering::Relaxed),
            ClientMsg::Ping { t, audio } => {
                sh.audio_on.store(audio, Ordering::Relaxed);
                sh.send(HostMsg::Pong { t }.encode());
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
    if let Some((h, stop, _)) = clip_thread {
        stop.store(true, Ordering::Relaxed);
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
    img: I420,
    scale: usize,
    enc: Option<H264>,
}

fn open_pipeline(sh: &Shared, settings: &HostSettings, monitor_index: &mut usize) -> Result<Pipeline, String> {
    let monitors = capture::enumerate_monitors().map_err(|e| format!("모니터 열거 실패: {e}"))?;
    if monitors.is_empty() {
        return Err("연결된 모니터가 없습니다 (모니터를 켜거나 HDMI 더미 플러그를 사용하세요)".into());
    }
    if *monitor_index >= monitors.len() {
        *monitor_index = 0;
    }
    let mon = &monitors[*monitor_index];
    let choose = |w: usize, h: usize| match settings.downscale {
        Downscale::Off => 1,
        Downscale::Half => 2,
        Downscale::Auto => {
            if w > 3200 || h > 2160 {
                2
            } else {
                1
            }
        }
    };
    // macOS 는 캡처 단계(GPU)에서 미리 줄일 수 있다: pre = 캡처가 이미 줄인 배율
    let want = choose(mon.rect.width().max(0) as usize, mon.rect.height().max(0) as usize);
    let (cap, pre) = capture::open(mon, want as u32).map_err(|e| format!("화면 캡처 시작 실패 ({}): {e}", mon.name))?;
    let pre = pre.max(1) as usize;
    // 원본 크기 기준으로 전체 축소 배율을 정하고, 남은 만큼만 변환 단계에서 줄인다
    let (sw, sh_) = (cap.width as usize * pre, cap.height as usize * pre);
    let mut conv = (choose(sw, sh_) / pre).max(1);
    let mut fw = (cap.width as usize / conv) & !1;
    let mut fh = (cap.height as usize / conv) & !1;
    // 인코더 한계(3840x2160)를 넘으면 강제로 축소 (변환 단계는 1/2 축소까지만 지원)
    if (fw > 3840 || fh > 2160) && conv == 1 {
        conv = 2;
        fw = (cap.width as usize / conv) & !1;
        fh = (cap.height as usize / conv) & !1;
    }
    let total = pre * conv;
    *sh.size.lock().unwrap() = (fw as u32, fh as u32);
    let virt = capture::virtual_desktop(&monitors);
    *sh.mapping.lock().unwrap() = Some(Mapping {
        scale: total as u32,
        monitor: mon.rect,
        virt,
    });
    log!(
        "캡처 시작: 모니터 {}/{} {} {}x{}{}",
        *monitor_index + 1,
        monitors.len(),
        mon.name,
        sw,
        sh_,
        if total > 1 { format!(" → {fw}x{fh} 로 축소") } else { String::new() }
    );
    sh.send(
        HostMsg::Hello {
            width: fw as u16,
            height: fh as u16,
            monitor: *monitor_index as u8,
            monitor_count: monitors.len() as u8,
            host_name: settings.host_name.clone(),
        }
        .encode(),
    );
    Ok(Pipeline { cap, img: I420::new(fw, fh), scale: conv, enc: None })
}

/// 원본 변경 영역 → (I420 사각형, 원본 읽기 사각형)
fn plan_regions(d: &Dirty, p: &Pipeline) -> (bool, Vec<Rect>, Vec<IRect>) {
    let (fw, fh) = (p.img.width, p.img.height);
    let full_rect = Rect { x0: 0, y0: 0, x1: fw, y1: fh };
    if d.full {
        return (true, vec![full_rect], Vec::new());
    }
    let rects: Vec<Rect> = d
        .rects
        .iter()
        .filter_map(|r| Rect::from_source(r.left, r.top, r.right, r.bottom, p.scale, fw, fh))
        .collect();
    let rects = convert::merge_rects(rects);
    let total: usize = rects.iter().map(|r| r.area()).sum();
    if total * 10 > fw * fh * 6 {
        return (true, vec![full_rect], Vec::new());
    }
    let s = p.scale as i32;
    let src = rects
        .iter()
        .map(|r| IRect {
            left: r.x0 as i32 * s,
            top: r.y0 as i32 * s,
            right: (r.x1 as i32 * s).min(p.cap.width as i32),
            bottom: (r.y1 as i32 * s).min(p.cap.height as i32),
        })
        .collect();
    (false, rects, src)
}

fn video_loop(sh: Arc<Shared>, settings: HostSettings) {
    sys::boost_thread();
    // 연결 중에는 절전/화면 꺼짐(→ 잠금화면) 방지
    let _awake = sys::KeepAwake::new();
    const REFINE_FRAMES: u32 = 2;
    let min_interval = Duration::from_secs_f64(1.0 / settings.encode.fps.clamp(1, 240) as f64);
    let refine_delay = Duration::from_millis(90);
    let max_inflight = settings.max_inflight.max(1);
    let start = Instant::now();

    let mut monitor_index = settings.monitor;
    let mut pipe: Option<Pipeline> = None;
    let mut cursors = CursorCache::default();
    let mut cursor_visible: Option<bool> = None;
    let mut last_error: Option<String> = None;
    let mut seq: u32 = 0;
    let mut last_encode = Instant::now() - Duration::from_secs(1);
    let mut refine_left = 0u32;
    let mut refine_at = Instant::now();
    let mut buf = Vec::with_capacity(1 << 20);
    let mut frames = 0u64;
    let mut bytes = 0u64;

    while !sh.stop.load(Ordering::Relaxed) {
        if sh.next_monitor.swap(false, Ordering::Relaxed) {
            monitor_index += 1;
            pipe = None;
        }
        if pipe.is_none() {
            match open_pipeline(&sh, &settings, &mut monitor_index) {
                Ok(p) => {
                    pipe = Some(p);
                    sh.want_key.store(true, Ordering::Relaxed);
                    if last_error.take().is_some() {
                        sh.send(HostMsg::Status { text: String::new() }.encode());
                    }
                }
                Err(e) => {
                    if last_error.as_deref() != Some(e.as_str()) {
                        log!("{e}");
                        sh.send(HostMsg::Status { text: e.clone() }.encode());
                        last_error = Some(e);
                    }
                    std::thread::sleep(Duration::from_millis(500));
                    continue;
                }
            }
        }
        let p = pipe.as_mut().unwrap();

        // 대기 시간 결정
        let now = Instant::now();
        let can_send = sh.inflight_len() < max_inflight;
        let want = p.cap.has_dirty()
            || sh.want_key.load(Ordering::Relaxed)
            || (refine_left > 0 && now >= refine_at);
        let timeout = if want && can_send {
            (last_encode + min_interval).saturating_duration_since(now).as_millis() as u32
        } else if want {
            3 // ACK 대기 중: 짧게 돌며 변경 영역 누적
        } else if refine_left > 0 {
            refine_at.saturating_duration_since(now).as_millis() as u32 + 1
        } else {
            250
        };

        match p.cap.acquire(timeout) {
            Ok(Some(ev)) => {
                if ev.image_updated {
                    refine_left = REFINE_FRAMES;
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
                log!("캡처 오류: {e}");
                pipe = None;
                std::thread::sleep(Duration::from_millis(300));
                continue;
            }
        }

        // 인코딩 여부 결정
        let now = Instant::now();
        if now < last_encode + min_interval || sh.inflight_len() >= max_inflight || !p.cap.has_image() {
            continue;
        }
        let dirty = p.cap.has_dirty();
        let refine = !dirty && refine_left > 0 && now >= refine_at;
        let key = sh.want_key.load(Ordering::Relaxed);
        if !(dirty || refine || key) {
            continue;
        }

        if dirty {
            let d = p.cap.take_dirty();
            let (full, rects, src_rects) = plan_regions(&d, p);
            let scale = p.scale;
            let img = &mut p.img;
            let r = p.cap.readback(full, &src_rects, |data, pitch| {
                for r in &rects {
                    convert::convert_rect(data, pitch, scale, img, *r);
                }
            });
            if let Err(e) = r {
                log!("화면 읽기 실패: {e}");
                pipe = None;
                continue;
            }
        }

        if p.enc.is_none() {
            match H264::new(&settings.encode) {
                Ok(e) => p.enc = Some(e),
                Err(e) => {
                    log!("인코더 생성 실패: {e}");
                    std::thread::sleep(Duration::from_secs(1));
                    continue;
                }
            }
        }
        let key = sh.want_key.swap(false, Ordering::Relaxed);
        let ts = start.elapsed().as_millis() as u64;
        let is_key = match p.enc.as_mut().unwrap().encode(&p.img, key, ts, &mut buf) {
            Ok(k) => k,
            Err(e) => {
                log!("인코딩 실패: {e}");
                p.enc = None;
                sh.want_key.store(true, Ordering::Relaxed);
                continue;
            }
        };
        last_encode = now;
        if refine {
            refine_left -= 1;
            refine_at = now + refine_delay * 2;
        }
        if buf.is_empty() {
            continue;
        }
        seq = seq.wrapping_add(1);
        frames += 1;
        bytes += buf.len() as u64;
        sh.frames.fetch_add(1, Ordering::Relaxed);
        sh.bytes.fetch_add(buf.len() as u64, Ordering::Relaxed);
        sh.push_inflight(seq);
        sh.send(encode_video(seq, p.img.width as u16, p.img.height as u16, is_key, &buf));
    }

    let secs = start.elapsed().as_secs_f64().max(0.001);
    log!(
        "영상 전송 통계: {frames} 프레임, 평균 {:.1} Mbps",
        bytes as f64 * 8.0 / secs / 1_000_000.0
    );
}
