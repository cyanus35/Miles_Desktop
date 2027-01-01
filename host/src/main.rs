//! Miles Desktop 호스트 (Windows, macOS).
//!
//! 사용법:
//!   Miles_Desktop_Host                 설정 파일(Miles_Desktop_Host.conf)로 실행
//!                           (Windows: 실행 파일과 같은 폴더, macOS: ~/Library/Application Support/Miles_Desktop)
//!   Miles_Desktop_Host --new-key       새 접속 키를 만들어 설정 파일에 저장
//!   Miles_Desktop_Host --bench         캡처/인코딩 성능 측정 (Windows)
//!   Miles_Desktop_Host --config PATH   다른 설정 파일 사용
//!
//! 설치 프로그램이 부르는 명령 (Windows, 관리자 권한):
//!   Miles_Desktop_Host --virtual-monitor install [quiet]   가상 모니터 드라이버 등록
//!   Miles_Desktop_Host --virtual-monitor remove            지우기

mod audio;
#[cfg(windows)]
mod bench;
#[cfg(windows)]
mod convert;
mod cursor;
mod encoder;
mod headless;
mod hub;
#[cfg(windows)]
mod oh264;
#[cfg(any(target_os = "macos", test))]
mod pcm;
mod platform;
mod rate;
mod report;
mod resolution;
mod session;
#[cfg(any(target_os = "macos", test))]
mod shortcut;
mod size;
mod types;
#[cfg(any(target_os = "macos", test))]
mod ways;

fn main() {
    app::main();
}

mod app {
    use std::collections::HashMap;
    use std::io::ErrorKind;
    use std::net::{IpAddr, TcpListener, UdpSocket};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::Ordering;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use miles_common::config::{read_text, Config};
    use miles_common::log;
    use miles_common::presence::default_state_dir;
    use miles_common::secure::{self, HandshakeError};

    use crate::encoder::{EncodeSettings, RcMode};
    use crate::hub::{self, Hub};
    use crate::platform::sys;
    use crate::session::{self, HostSettings};
    use crate::size::Downscale;

    const DEFAULT_CONFIG: &str = r#"# Miles Desktop 호스트 설정
# 수정 후 호스트를 다시 시작하면 적용됩니다.

# 접속을 받을 주소:포트. 0.0.0.0 = 모든 네트워크(LAN, Tailscale 등)
listen = 0.0.0.0:47800

# 접속 키 (클라이언트 설정과 똑같아야 함). 바꾸려면 Miles_Desktop_Host --new-key
key = "__KEY__"

# 처음 보여줄 모니터 번호 (0 = 주 모니터). 클라이언트에서 Ctrl+Option+Cmd+M 으로 전환
monitor = 0

# 최대 초당 프레임 수
max_fps = 60

# 가장 높은 비트레이트 (kbps). 회선이 느리면 이보다 낮게 저절로 맞추고, 화면이 정지해 있으면 거의 0 으로 내려갑니다.
bitrate_kbps = 20000

# (윈도우에서 공유할 때) 화질 범위 (QP, 낮을수록 선명/용량 큼). 글자 위주 작업이면 기본값 권장
qp_min = 12
qp_max = 36

# 보내는 그림 줄이기: auto | off | half (늘 1/2)
# auto 는 맥이면 접속한 기기의 모니터가 보여 줄 수 있는 크기까지, 윈도우면 4K 이상일 때 1/2 로 줄입니다.
downscale = auto

# 텍스트 클립보드 동기화
clipboard = true

# 이 컴퓨터에서 나는 소리를 접속한 기기에서도 들려줌 (맥은 macOS 13 이상)
audio = true

# 소리 품질 (kbps)
audio_kbps = 128

# 응답(ACK)을 기다리지 않고 보낼 프레임 수. 회선이 멀어서 응답이 늦으면 저절로 더 보내므로 그대로 두면 됩니다.
max_inflight = 3

# (맥에서 공유할 때) 윈도우에서 접속하면 Ctrl+C 같은 단축키를 맥의 단축키(⌘C)로 바꿔서 받음.
# false 면 자리 그대로: Ctrl → control, Win → ⌘, Alt → option
windows_shortcuts = true
"#;

    /// 패킷을 보내지 않고 라우팅 테이블로 로컬 IP 를 알아낸다.
    fn route_ip(target: &str) -> Option<IpAddr> {
        let s = UdpSocket::bind("0.0.0.0:0").ok()?;
        s.connect(target).ok()?;
        s.local_addr().ok().map(|a| a.ip())
    }

    fn write_key(path: &Path, key: &str) -> std::io::Result<()> {
        let text = read_text(path)?;
        let mut out = String::new();
        let mut replaced = false;
        for line in text.lines() {
            if line.trim_start().starts_with("key") && line.contains('=') && !replaced {
                out.push_str(&format!("key = \"{key}\"\n"));
                replaced = true;
            } else {
                out.push_str(line);
                out.push('\n');
            }
        }
        if !replaced {
            out.push_str(&format!("key = \"{key}\"\n"));
        }
        std::fs::write(path, out)
    }

    /// Miles Desktop 대시보드가 만드는 '꺼짐' 표시 파일.
    /// 관리자 권한 없이 켜고 끌 수 있도록 사용자 상태 폴더에 둔다
    /// (Windows: %LOCALAPPDATA%\Miles_Desktop, macOS: ~/Library/Application Support/Miles_Desktop).
    /// 파일이 있으면 접속을 받지 않으며, 컴퓨터를 다시 켜도 꺼진 상태가 유지된다.
    fn disabled_flag() -> PathBuf {
        default_state_dir().join("host-disabled")
    }

    /// 진행 중인 연결(핸드셰이크·대기·세션) 수
    static CONNS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    const MAX_CONNS: usize = 24;

    struct ConnSlot;

    impl ConnSlot {
        fn take() -> Option<ConnSlot> {
            let n = CONNS.fetch_add(1, Ordering::SeqCst);
            if n >= MAX_CONNS {
                CONNS.fetch_sub(1, Ordering::SeqCst);
                return None;
            }
            Some(ConnSlot)
        }
    }

    impl Drop for ConnSlot {
        fn drop(&mut self) {
            CONNS.fetch_sub(1, Ordering::SeqCst);
        }
    }

    struct Limiter {
        map: HashMap<IpAddr, (u32, Instant)>,
    }

    impl Limiter {
        fn blocked(&mut self, ip: IpAddr) -> bool {
            match self.map.get(&ip) {
                Some((n, t)) if *n >= 5 && t.elapsed() < Duration::from_secs(60) => true,
                Some((_, t)) if t.elapsed() >= Duration::from_secs(60) => {
                    self.map.remove(&ip);
                    false
                }
                _ => false,
            }
        }
        fn fail(&mut self, ip: IpAddr) {
            // 오래된 기록은 정리 (주소가 계속 바뀌어도 표가 끝없이 커지지 않도록)
            if self.map.len() > 256 {
                self.map.retain(|_, (_, t)| t.elapsed() < Duration::from_secs(60));
            }
            let e = self.map.entry(ip).or_insert((0, Instant::now()));
            e.0 += 1;
            e.1 = Instant::now();
        }
        fn success(&mut self, ip: IpAddr) {
            self.map.remove(&ip);
        }
    }

    fn print_help() {
        println!(
            "Miles Desktop 호스트 {}\n\n\
             Miles_Desktop_Host                 실행 (설정: {})\n\
             Miles_Desktop_Host --new-key       새 접속 키 생성\n\
             Miles_Desktop_Host --bench         캡처/인코딩 성능 측정 (Windows)\n\
             Miles_Desktop_Host --config PATH   다른 설정 파일 사용",
            env!("CARGO_PKG_VERSION"),
            sys::default_config_path().display()
        );
    }

    pub fn main() {
        sys::init_process();

        let args: Vec<String> = std::env::args().skip(1).collect();
        if args.iter().any(|a| a == "-h" || a == "--help") {
            print_help();
            return;
        }
        #[cfg(windows)]
        if let Some(i) = args.iter().position(|a| a == "--virtual-monitor") {
            use crate::platform::virtual_monitor::{install, remove};
            let done = match args.get(i + 1).map(String::as_str) {
                Some("install") => install(args.iter().any(|a| a == "quiet")),
                Some("remove") => remove(),
                _ => Err("--virtual-monitor install | remove".into()),
            };
            if let Err(e) = done {
                eprintln!("{e}");
                std::process::exit(1);
            }
            return;
        }
        let config_path = args
            .iter()
            .position(|a| a == "--config")
            .and_then(|i| args.get(i + 1))
            .map(PathBuf::from)
            .unwrap_or_else(sys::default_config_path);

        if !config_path.exists() {
            if let Some(dir) = config_path.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let text = DEFAULT_CONFIG.replace("__KEY__", &secure::generate_key());
            if let Err(e) = std::fs::write(&config_path, text) {
                eprintln!("설정 파일을 만들 수 없습니다 ({}): {e}", config_path.display());
                std::process::exit(1);
            }
            println!("새 설정 파일을 만들었습니다: {}", config_path.display());
        }
        if args.iter().any(|a| a == "--new-key") {
            let key = secure::generate_key();
            match write_key(&config_path, &key) {
                Ok(()) => println!("새 접속 키: {key}\n(클라이언트 설정의 key 도 바꿔주세요)"),
                Err(e) => eprintln!("키 저장 실패: {e}"),
            }
            return;
        }

        let cfg = match Config::load(&config_path) {
            Ok(c) => c,
            Err(e) => {
                eprintln!("설정 파일을 읽을 수 없습니다 ({}): {e}", config_path.display());
                std::process::exit(1);
            }
        };
        #[cfg(target_os = "macos")]
        crate::platform::input::set_windows_shortcuts(cfg.bool_or("windows_shortcuts", true));
        let encode = EncodeSettings {
            bitrate_kbps: cfg.u32_or("bitrate_kbps", 20_000).clamp(500, 200_000),
            fps: cfg.u32_or("max_fps", 60).clamp(5, 240),
            qp_min: cfg.u32_or("qp_min", 12).min(51) as u8,
            qp_max: cfg.u32_or("qp_max", 36).min(51) as u8,
            rc: cfg.str("rate_control").and_then(RcMode::parse).unwrap_or(RcMode::Bitrate),
            threads: cfg.u32_or("encoder_threads", 4).clamp(1, 16) as u16,
            complexity: cfg.u32_or("encoder_complexity", 0).min(2) as u8,
            screen: cfg.string_or("content", "camera") == "screen",
        };
        let settings = HostSettings {
            monitor: cfg.u32_or("monitor", 0) as usize,
            encode,
            downscale: match cfg.string_or("downscale", "auto").to_ascii_lowercase().as_str() {
                "off" | "none" | "full" => Downscale::Off,
                "half" | "2" => Downscale::Half,
                _ => Downscale::Auto,
            },
            clipboard: cfg.bool_or("clipboard", true),
            audio_kbps: cfg.bool_or("audio", true).then(|| cfg.u32_or("audio_kbps", 128).clamp(32, 320)),
            max_inflight: cfg.u32_or("max_inflight", 3).clamp(1, 16) as usize,
            host_name: sys::host_name(),
        };

        if args.iter().any(|a| a == "--bench") {
            #[cfg(windows)]
            crate::bench::run(&settings);
            #[cfg(not(windows))]
            eprintln!("--bench 는 Windows 에서만 지원합니다.");
            return;
        }

        let key = match cfg.str("key") {
            Some(k) if !k.trim().is_empty() => k.to_string(),
            _ => {
                eprintln!("설정 파일에 key 가 없습니다. Miles_Desktop_Host --new-key 로 만드세요.");
                std::process::exit(1);
            }
        };
        if key.trim().len() < 12 {
            println!("⚠ 접속 키가 짧습니다 ({}자). 인터넷에 노출된다면 16자 이상을 권장합니다.", key.trim().len());
        }
        let psk = secure::derive_psk(&key);

        let mut listen = cfg.string_or("listen", "0.0.0.0:47800");
        if let Some(i) = args.iter().position(|a| a == "--port") {
            if let Some(p) = args.get(i + 1) {
                listen = format!("0.0.0.0:{p}");
            }
        }
        // MILES_STATE_DIR: 개발·시험용 (설치된 호스트와 분리)
        if std::env::var_os("MILES_STATE_DIR").is_none() && sys::already_running() {
            // 정상 종료(0): 자동 실행이 '비정상 종료'로 보고 다시 시작하지 않게 한다
            eprintln!("Miles Desktop 호스트가 이미 실행 중입니다. (켜기/끄기는 Miles Desktop 대시보드에서)");
            std::process::exit(0);
        }
        let flag = Arc::new(disabled_flag());
        let port = listen
            .rsplit(':')
            .next()
            .and_then(|p| p.parse::<u16>().ok())
            .unwrap_or(miles_common::DEFAULT_PORT);

        println!("──────────────────────────────────────────────");
        println!(" Miles Desktop 호스트 {}  ·  포트 {port}", env!("CARGO_PKG_VERSION"));
        println!("──────────────────────────────────────────────");
        println!(" 설정 파일 : {}", config_path.display());
        // 백그라운드 실행(작업 스케줄러, LaunchAgent)에서는 출력이 로그 파일로 가므로 키를 남기지 않는다
        if std::io::IsTerminal::is_terminal(&std::io::stdout()) {
            println!(" 접속 키   : {}", key.trim());
        } else {
            println!(" 접속 키   : (설정 파일 참고)");
        }
        if let Some(ip) = route_ip("100.100.100.100:53").filter(|ip| ip.to_string().starts_with("100.")) {
            println!(" Tailscale : {ip}:{port}");
        }
        if let Some(ip) = route_ip("8.8.8.8:80") {
            println!(" LAN       : {ip}:{port}");
        }
        let warnings = sys::permission_warnings();
        if !warnings.is_empty() {
            println!();
            for (i, w) in warnings.iter().enumerate() {
                println!(" {}{w}", if i == 0 { "⚠ " } else { "  " });
            }
        }
        println!(" 켜기/끄기 : 'Miles Desktop' 대시보드");
        println!(" 꺼짐 표시 : {}", flag.display());
        println!("──────────────────────────────────────────────");

        let settings = Arc::new(settings);
        let psk = Arc::new(psk);
        let hub = Arc::new(Hub::default());
        if let Some(dir) = flag.parent() {
            hub.set_state_dir(dir.to_path_buf());
        }
        hub::spawn_status_writer(
            hub.clone(),
            flag.with_file_name("host-status.json"),
            port,
            settings.host_name.clone(),
        );
        // macOS: 권한이 없으면 대시보드의 활동 기록에도 남긴다
        #[cfg(target_os = "macos")]
        for w in warnings.iter().filter(|w| !w.starts_with(' ')) {
            hub.event("error", w.clone());
        }
        let limiter = Arc::new(Mutex::new(Limiter { map: HashMap::new() }));

        // 접속 대기 루프. '꺼짐' 표시 파일을 주기적으로 확인해서
        // 꺼지면 포트를 닫고 현재 연결을 끊으며, 다시 켜지면 포트를 연다.
        let mut listener: Option<TcpListener> = None;
        let mut disabled: Option<bool> = None;
        let mut bind_error_logged = false;
        let mut accept_errors = 0u32;
        loop {
            // 새 접속이 오거나 0.4초가 지날 때마다 한 바퀴 돈다
            let now = flag.exists();
            if disabled != Some(now) {
                disabled = Some(now);
                hub.disabled.store(now, Ordering::SeqCst);
                if now {
                    listener = None;
                    hub.kick_all();
                    hub.set_note("");
                    hub.event("off", "꺼짐: 접속을 받지 않습니다".into());
                }
            }
            hub.check_monitors();
            if disabled == Some(true) {
                std::thread::sleep(Duration::from_millis(400));
                continue;
            }
            let Some(l) = listener.as_ref() else {
                match TcpListener::bind(&listen).and_then(|l| l.set_nonblocking(true).map(|_| l)) {
                    Ok(l) => {
                        listener = Some(l);
                        bind_error_logged = false;
                        hub.set_note("");
                        hub.event("on", format!("켜짐: 접속 대기 중 (포트 {port})"));
                    }
                    Err(e) => {
                        if !bind_error_logged {
                            hub.set_note(&format!("포트 {port} 를 열 수 없습니다: {e}"));
                            hub.event("error", format!("{listen} 에서 대기할 수 없습니다: {e} (2초마다 다시 시도)"));
                            bind_error_logged = true;
                        }
                        std::thread::sleep(Duration::from_secs(2));
                    }
                }
                continue;
            };
            if !sys::wait_incoming(l, 400) {
                continue;
            }
            let (stream, peer) = match l.accept() {
                Ok(x) => {
                    accept_errors = 0;
                    x
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(50));
                    continue;
                }
                Err(e) => {
                    // 접속하려던 기기가 바로 끊은 경우는 다음 접속부터 괜찮다. 계속 실패하면 포트를 다시 연다
                    accept_errors += 1;
                    if accept_errors == 1 {
                        log!("accept 실패: {e}");
                    }
                    std::thread::sleep(Duration::from_millis(200));
                    if accept_errors >= 10 {
                        accept_errors = 0;
                        listener = None;
                    }
                    continue;
                }
            };
            // 대기 소켓이 non-blocking 이므로 받은 소켓은 다시 blocking 으로
            if stream.set_nonblocking(false).is_err() {
                continue;
            }
            // 동시에 처리하는 연결 수 제한 (연결이 몰려도 스레드·메모리가 끝없이 늘지 않도록)
            let Some(slot) = ConnSlot::take() else {
                log!("동시 연결이 너무 많아 거부: {peer}");
                continue;
            };
            let settings = settings.clone();
            let psk = psk.clone();
            let hub = hub.clone();
            let limiter = limiter.clone();
            std::thread::spawn(move || {
                let _slot = slot;
                let blocked = limiter.lock().unwrap().blocked(peer.ip());
                match secure::host_handshake(stream, &psk, blocked) {
                    Ok(ch) => {
                        limiter.lock().unwrap().success(peer.ip());
                        if hub.disabled.load(Ordering::SeqCst) {
                            log!("꺼짐 상태라 접속을 끊습니다: {peer}");
                            return;
                        }
                        session::run(ch, peer, (*settings).clone(), &hub);
                    }
                    Err(HandshakeError::AuthFailed) => {
                        hub.event("auth", format!("인증 실패: {} (접속 키 불일치)", peer.ip()));
                        limiter.lock().unwrap().fail(peer.ip());
                    }
                    Err(HandshakeError::Blocked) => {
                        hub.event("blocked", format!("차단 중인 주소의 접속 거부: {}", peer.ip()))
                    }
                    Err(HandshakeError::VersionMismatch { peer: v }) => {
                        hub.event("version", format!("버전 불일치로 거부: {} (클라이언트 v{v})", peer.ip()))
                    }
                    Err(e) => log!("핸드셰이크 실패: {peer}: {e}"),
                }
            });
        }
    }
}
