//! 네트워크 스레드: 연결/재연결, 수신 메시지를 UI 스레드로 전달, 송신 큐 처리.

use std::net::{TcpStream, ToSocketAddrs};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use winit::event_loop::EventLoopProxy;

use miles_common::proto::{ClientMsg, HostMsg};
use miles_common::secure::{self, HandshakeError, SecureWriter};
use miles_common::{log, presence, DEFAULT_PORT};

use crate::audio::Player;

/// 네트워크 → UI 이벤트
#[derive(Debug)]
pub enum NetEvent {
    Status(String),
    Connected { host_name: String, width: u16, height: u16, monitor: u8, monitor_count: u8 },
    /// 재시도하지 않는 오류 (키 불일치 등)
    Fatal(String),
    Disconnected(String),
    Video { seq: u32, width: u16, height: u16, keyframe: bool, data: Vec<u8> },
    /// 소프트웨어 디코딩 경로: 공유 슬롯에 새 프레임이 들어옴
    #[cfg_attr(not(soft), allow(dead_code))]
    SoftFrame { width: u16, height: u16 },
    CursorShape { id: u32, width: u16, height: u16, hot_x: u16, hot_y: u16, rgba: Vec<u8> },
    CursorSet { id: u32 },
    CursorVisible(bool),
    Clipboard(String),
    HostStatus(String),
    Rtt(f64),
    /// Windows 키보드 훅이 가로챈 키 (네트워크가 아니라 win.rs 에서 온다)
    #[cfg(windows)]
    LocalKey(crate::win::RawKey),
}

/// 영상 처리 방식
pub enum VideoSink {
    /// UI 스레드로 전달 (macOS VideoToolbox)
    Forward,
    /// 네트워크 스레드에서 바로 디코딩
    #[cfg(soft)]
    Soft(crate::soft::SoftDecoder),
}

#[derive(Clone, Copy)]
pub struct Options {
    /// 소리를 켠 채로 시작
    pub audio: bool,
    /// 5초마다 소리 상태를 로그로
    pub stats: bool,
    /// 호스트에 알려 줄 화면 크기 ([`NetHandle::set_screen`])
    pub screen: (u16, u16),
}

#[derive(Clone)]
pub struct NetHandle {
    tx: Arc<Mutex<Option<Sender<Vec<u8>>>>>,
    quit: Arc<AtomicBool>,
    audio: Arc<AtomicBool>,
    /// 화면 크기 (가로 16비트, 세로 16비트)
    screen: Arc<AtomicU32>,
    /// 핑 시각의 기준
    epoch: Instant,
}

impl NetHandle {
    pub fn send(&self, msg: &ClientMsg) {
        if let Some(tx) = self.tx.lock().unwrap().as_ref() {
            let _ = tx.send(msg.encode());
        }
    }

    /// 원격 소리를 듣는 중인지
    pub fn audio(&self) -> bool {
        self.audio.load(Ordering::Relaxed)
    }

    /// 원격 소리 켜기/끄기. 꺼 두면 호스트가 소리를 보내지 않는다
    pub fn set_audio(&self, on: bool) {
        self.audio.store(on, Ordering::Relaxed);
        self.send(&self.ping());
    }

    /// 호스트가 해상도를 맞출 화면 크기 (픽셀). (0, 0) 이면 맞추지 않는다. 다음 핑에 실려 간다
    pub fn set_screen(&self, (w, h): (u16, u16)) {
        self.screen.store((w as u32) << 16 | h as u32, Ordering::Relaxed);
    }

    fn ping(&self) -> ClientMsg {
        let s = self.screen.load(Ordering::Relaxed);
        ClientMsg::Ping {
            t: self.epoch.elapsed().as_micros() as u64,
            audio: self.audio(),
            screen: ((s >> 16) as u16, s as u16),
            mac: cfg!(target_os = "macos"),
        }
    }

    pub fn quit(&self) {
        self.quit.store(true, Ordering::SeqCst);
        *self.tx.lock().unwrap() = None;
    }
}

/// "host", "host:port", "1.2.3.4", "[::1]:47800", "::1" 등을 "host:port" 로.
pub fn normalize_addr(s: &str) -> String {
    let s = s.trim();
    if s.parse::<std::net::SocketAddr>().is_ok() {
        return s.to_string();
    }
    if s.parse::<std::net::Ipv6Addr>().is_ok() {
        return format!("[{s}]:{DEFAULT_PORT}");
    }
    if s.starts_with('[') {
        return if s.contains("]:") { s.to_string() } else { format!("{s}:{DEFAULT_PORT}") };
    }
    if s.contains(':') {
        s.to_string()
    } else {
        format!("{s}:{DEFAULT_PORT}")
    }
}

fn connect(addr: &str) -> std::io::Result<TcpStream> {
    let mut last = std::io::Error::other(crate::i18n::addr_not_found());
    for a in addr.to_socket_addrs()? {
        match TcpStream::connect_timeout(&a, Duration::from_secs(5)) {
            Ok(s) => return Ok(s),
            Err(e) => last = e,
        }
    }
    Err(last)
}

pub fn start(
    addr: String,
    key: String,
    proxy: EventLoopProxy<NetEvent>,
    sink: VideoSink,
    state_dir: PathBuf,
    opts: Options,
) -> NetHandle {
    let handle = NetHandle {
        tx: Arc::new(Mutex::new(None)),
        quit: Arc::new(AtomicBool::new(false)),
        audio: Arc::new(AtomicBool::new(opts.audio)),
        screen: Arc::default(),
        epoch: Instant::now(),
    };
    handle.set_screen(opts.screen);
    let h = handle.clone();
    std::thread::Builder::new()
        .name("net".into())
        .spawn(move || net_main(addr, key, proxy, sink, h, state_dir, opts.stats))
        .expect("net thread");
    handle
}

fn sleep_unless_quit(quit: &AtomicBool, d: Duration) {
    let end = Instant::now() + d;
    while Instant::now() < end && !quit.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn net_main(
    addr: String,
    key: String,
    proxy: EventLoopProxy<NetEvent>,
    mut sink: VideoSink,
    h: NetHandle,
    state_dir: PathBuf,
    audio_stats: bool,
) {
    let _ = proxy.send_event(NetEvent::Status(crate::i18n::checking_key()));
    let psk = secure::derive_psk(&key);
    let mut player = Player::new();
    let mut stats_at = Instant::now();
    let mut attempt = 0u32;
    while !h.quit.load(Ordering::Relaxed) {
        // 이 기기가 원격 제어되는 중이면 다른 기기에 연결하지 않는다 (서로 제어하면 화면이 끝없이 겹침)
        if presence::host_live(&state_dir) {
            let _ = proxy.send_event(NetEvent::Fatal(crate::i18n::host_live()));
            return;
        }
        attempt += 1;
        let _ = proxy.send_event(NetEvent::Status(if attempt == 1 {
            crate::i18n::connecting(&addr)
        } else {
            crate::i18n::reconnecting(attempt)
        }));
        let stream = match connect(&addr) {
            Ok(s) => s,
            Err(e) => {
                let _ = proxy.send_event(NetEvent::Disconnected(crate::i18n::connect_failed(&e)));
                sleep_unless_quit(&h.quit, Duration::from_secs(2));
                continue;
            }
        };
        let ch = match secure::client_handshake(stream, &psk) {
            Ok(ch) => ch,
            Err(e @ (HandshakeError::AuthFailed | HandshakeError::VersionMismatch { .. } | HandshakeError::BadMagic)) => {
                let _ = proxy.send_event(NetEvent::Fatal(crate::i18n::handshake(&e)));
                return;
            }
            Err(e @ HandshakeError::Blocked) => {
                let _ = proxy.send_event(NetEvent::Disconnected(crate::i18n::handshake(&e)));
                sleep_unless_quit(&h.quit, Duration::from_secs(60));
                continue;
            }
            Err(e) => {
                let _ = proxy.send_event(NetEvent::Disconnected(crate::i18n::handshake(&e)));
                sleep_unless_quit(&h.quit, Duration::from_secs(2));
                continue;
            }
        };
        attempt = 0;
        log!("연결됨: {addr}");

        let secure::Channel { mut reader, writer, control } = ch;
        let (wtx, wrx) = mpsc::channel::<Vec<u8>>();
        *h.tx.lock().unwrap() = Some(wtx.clone());
        let pinger = h.clone();
        let writer_thread = std::thread::Builder::new()
            .name("writer".into())
            .spawn(move || writer_loop(writer, wrx, pinger))
            .expect("writer thread");

        #[cfg(soft)]
        if let VideoSink::Soft(dec) = &mut sink {
            dec.reset();
        }
        #[cfg(soft)]
        let mut key_request: Option<Instant> = None;

        let reason = loop {
            let raw = match reader.recv() {
                Ok(m) => m,
                Err(e) => break crate::i18n::connection_lost(&e),
            };
            let msg = match HostMsg::decode(&raw) {
                Ok(m) => m,
                Err(e) => break format!("{e}"),
            };
            let ev = match msg {
                HostMsg::Hello { width, height, monitor, monitor_count, host_name } => {
                    NetEvent::Connected { host_name, width, height, monitor, monitor_count }
                }
                HostMsg::Video { seq, width, height, keyframe, data } => match &mut sink {
                    VideoSink::Forward => NetEvent::Video { seq, width, height, keyframe, data },
                    #[cfg(soft)]
                    VideoSink::Soft(dec) => {
                        let ok = dec.decode(&data, keyframe);
                        let _ = wtx.send(ClientMsg::FrameAck { seq }.encode());
                        match ok {
                            Ok(true) => NetEvent::SoftFrame { width, height },
                            Ok(false) => continue,
                            Err(()) => {
                                // 키프레임이 오는 동안 도착하는 프레임마다 다시 요청하지 않는다
                                if key_request.is_none_or(|t| t.elapsed() > Duration::from_millis(500)) {
                                    key_request = Some(Instant::now());
                                    let _ = wtx.send(ClientMsg::RequestKeyframe.encode());
                                }
                                continue;
                            }
                        }
                    }
                },
                HostMsg::CursorShape { id, width, height, hot_x, hot_y, rgba } => {
                    NetEvent::CursorShape { id, width, height, hot_x, hot_y, rgba }
                }
                HostMsg::CursorSet { id } => NetEvent::CursorSet { id },
                HostMsg::CursorVisible { visible } => NetEvent::CursorVisible(visible),
                HostMsg::Clipboard { text } => NetEvent::Clipboard(text),
                HostMsg::Status { text } => NetEvent::HostStatus(text),
                HostMsg::Audio { data } => {
                    if h.audio() {
                        player.packet(&data);
                    } else {
                        player.clear();
                    }
                    continue;
                }
                HostMsg::Pong { t } => {
                    let now = h.epoch.elapsed().as_micros() as u64;
                    if audio_stats && stats_at.elapsed() >= Duration::from_secs(5) {
                        stats_at = Instant::now();
                        let (gaps, secs, target) = player.stats();
                        log!("소리 {} 패킷 · 재생 {secs:.1}초 · 끊김 {gaps}번 · 버퍼 {target}ms", player.packets);
                    }
                    NetEvent::Rtt(now.saturating_sub(t) as f64 / 1000.0)
                }
            };
            if proxy.send_event(ev).is_err() {
                break crate::i18n::window_closed();
            }
        };
        player.clear();
        *h.tx.lock().unwrap() = None;
        drop(wtx);
        let _ = control.shutdown(std::net::Shutdown::Both);
        let _ = writer_thread.join();
        log!("{reason}");
        if h.quit.load(Ordering::Relaxed) {
            break;
        }
        let _ = proxy.send_event(NetEvent::Disconnected(reason));
        sleep_unless_quit(&h.quit, Duration::from_millis(1500));
    }
}

fn writer_loop(mut w: SecureWriter, rx: Receiver<Vec<u8>>, h: NetHandle) {
    let ping_every = Duration::from_secs(2);
    let mut last_ping = Instant::now() - ping_every;
    loop {
        let wait = (last_ping + ping_every).saturating_duration_since(Instant::now());
        match rx.recv_timeout(wait) {
            Ok(m) => {
                let mut ok = w.queue(&m).is_ok();
                while ok {
                    match rx.try_recv() {
                        Ok(m) => ok = w.queue(&m).is_ok(),
                        Err(_) => break,
                    }
                }
                if !ok || w.flush().is_err() {
                    break;
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        if last_ping.elapsed() >= ping_every {
            last_ping = Instant::now();
            if w.send(&h.ping().encode()).is_err() {
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses() {
        assert_eq!(normalize_addr("100.64.1.2"), "100.64.1.2:47800");
        assert_eq!(normalize_addr("100.64.1.2:5000"), "100.64.1.2:5000");
        assert_eq!(normalize_addr("my-pc"), "my-pc:47800");
        assert_eq!(normalize_addr("my-pc.tailnet.ts.net:9"), "my-pc.tailnet.ts.net:9");
        assert_eq!(normalize_addr("::1"), "[::1]:47800");
        assert_eq!(normalize_addr("[::1]:5"), "[::1]:5");
        assert_eq!(normalize_addr("[fe80::1]"), "[fe80::1]:47800");
    }
}
