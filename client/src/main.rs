//! Miles Desktop 클라이언트 (macOS, Windows).
//!
//! 사용법:
//!   Miles_Desktop_Client                 설정 파일로 접속
//!                             (macOS: ~/.config/miles_desktop/client.conf, Windows: %APPDATA%\Miles_Desktop\client.conf)
//!   Miles_Desktop_Client --setup         접속 주소/키를 묻고 설정 파일 생성
//!   Miles_Desktop_Client --host H --key K
//!   Miles_Desktop_Client --host H        (접속 키는 MILES_KEY 환경 변수로: 대시보드가 이렇게 연다)
//!   Miles_Desktop_Client --soft          (macOS, soft-decode 빌드) 소프트웨어 디코딩 사용
//!
//! 단축키 (macOS: Control+Option+Command, Windows: Ctrl+Alt+Win 과 함께):
//!   F  전체 화면 전환     M  다음 모니터     S  소리 끄기/켜기     Q  종료

// Windows: 콘솔 창 없이 실행 (터미널에서 실행하면 그 터미널에 로그를 출력)
#![cfg_attr(windows, windows_subsystem = "windows")]

mod app;
mod audio;
mod i18n;
mod keymap;
#[cfg(target_os = "macos")]
mod mac;
mod net;
#[cfg(soft)]
mod soft;
#[cfg(windows)]
mod win;
#[cfg(windows)]
mod win_audio;

use std::io::{BufRead, IsTerminal, Write};
use std::path::PathBuf;

use miles_common::config::Config;
use winit::event_loop::{DeviceEvents, EventLoop};

use crate::app::{App, ClientOptions};
use crate::keymap::{CommandAs, KeyOptions};
use crate::net::NetEvent;

const CONFIG_TEMPLATE: &str = r#"# Miles Desktop 클라이언트 설정

# 원격 컴퓨터 주소 (Tailscale IP 권장, 예: 100.101.102.103 또는 100.101.102.103:47800)
host = "__HOST__"

# 접속 키 (원격 컴퓨터 Miles_Desktop_Host.conf 의 key 와 같아야 함)
key = "__KEY__"

__KEYBOARD__
# 스크롤 속도 배율 (너무 빠르면 0.5 등으로)
scroll_speed = 1.0

# 텍스트 클립보드 동기화
clipboard = true

# 원격 컴퓨터의 소리 듣기 (false 면 소리를 끈 채로 시작)
audio = true

# 원격 컴퓨터의 화면이 더 크면 연결하는 동안 이 화면에 맞는 해상도로 바꿈
# (대시보드의 설정에서 '최적 해상도 자동 선택'을 끄면 true 여도 바꾸지 않음)
auto_resolution = true

# 시작할 때 전체 화면
fullscreen = false
"#;

#[cfg(not(windows))]
const KEYBOARD_SETTINGS: &str = r#"# Command(⌘) 키: win = Windows 키 / ctrl = Ctrl 키 (⌘C·⌘V 로 복사·붙여넣기)
command_key = win

# 오른쪽 ⌘ 를 한/영 전환 키로 사용
right_command_hangul = true

# 오른쪽 ⌥ 를 한자 키로 사용 (false 면 오른쪽 Alt)
right_option_hanja = false
"#;

#[cfg(windows)]
const KEYBOARD_SETTINGS: &str = r#"# 창이 활성일 때 Win 키, Alt+Tab, Alt+F4 같은 시스템 단축키도 원격으로 보냄
# (false 면 내 PC 에서 동작. Ctrl+Alt+Del 은 항상 내 PC)
capture_system_keys = true
"#;

#[cfg(target_os = "macos")]
const HOTKEY_MODS: &str = "Control+Option+Command";
#[cfg(not(target_os = "macos"))]
const HOTKEY_MODS: &str = "Ctrl+Alt+Win";

fn config_path(args: &[String]) -> PathBuf {
    if let Some(p) = args.iter().position(|a| a == "--config").and_then(|i| args.get(i + 1)) {
        return PathBuf::from(p);
    }
    #[cfg(windows)]
    let (path, old) = {
        let base = PathBuf::from(std::env::var("APPDATA").unwrap_or_else(|_| ".".into()));
        (base.join("Miles_Desktop").join("client.conf"), base.join("RemoteDesk").join("client.conf"))
    };
    #[cfg(not(windows))]
    let (path, old) = {
        let base = PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| ".".into())).join(".config");
        (base.join("miles_desktop").join("client.conf"), base.join("remotedesk").join("client.conf"))
    };
    // 예전 이름(RemoteDesk)으로 만든 설정만 있으면 그것을 계속 쓴다
    if !path.exists() && old.exists() {
        return old;
    }
    path
}

fn arg_value(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned()
}

fn prompt(label: &str) -> String {
    print!("{label}");
    let _ = std::io::stdout().flush();
    let mut line = String::new();
    let _ = std::io::stdin().lock().read_line(&mut line);
    line.trim().to_string()
}

fn run_setup(path: &PathBuf) -> bool {
    println!("Miles Desktop 클라이언트 설정");
    println!("(원격 컴퓨터의 Miles Desktop 대시보드에 주소와 접속 키가 표시됩니다)\n");
    let host = prompt("원격 컴퓨터 주소 (예: 100.101.102.103): ");
    let key = prompt("접속 키: ");
    if host.is_empty() || key.is_empty() {
        eprintln!("주소와 키를 모두 입력해야 합니다.");
        return false;
    }
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let text =
        CONFIG_TEMPLATE.replace("__KEYBOARD__", KEYBOARD_SETTINGS).replace("__HOST__", &host).replace("__KEY__", &key);
    match std::fs::write(path, text) {
        Ok(()) => {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
            }
            println!("\n저장했습니다: {}", path.display());
            true
        }
        Err(e) => {
            eprintln!("설정 파일 저장 실패: {e}");
            false
        }
    }
}

fn main() {
    #[cfg(windows)]
    unsafe {
        // 터미널에서 실행했으면 그 콘솔에 붙어서 로그/도움말을 보여준다
        let _ = windows::Win32::System::Console::AttachConsole(windows::Win32::System::Console::ATTACH_PARENT_PROCESS);
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "-h" || a == "--help") {
        println!(
            "Miles Desktop 클라이언트 {}\n\n\
             Miles_Desktop_Client                  설정 파일로 접속\n\
             Miles_Desktop_Client --setup          접속 주소/키 설정\n\
             Miles_Desktop_Client --host H --key K 설정 파일 없이 접속 (키는 MILES_KEY 환경 변수로도)\n\
             Miles_Desktop_Client --name 이름      창 제목에 쓸 기기 이름\n\
             Miles_Desktop_Client --config PATH    다른 설정 파일 사용\n\
             Miles_Desktop_Client --soft           소프트웨어 디코딩 (macOS soft-decode 빌드에서만)\n\
             Miles_Desktop_Client --fullscreen     전체 화면으로 시작\n\
             Miles_Desktop_Client --mute           소리를 끈 채로 시작\n\
             Miles_Desktop_Client --view-only      보기만 (키보드/마우스를 보내지 않음)\n\
             Miles_Desktop_Client --keep-resolution 원격 컴퓨터의 해상도를 이 화면에 맞추지 않음\n\
             Miles_Desktop_Client --stats          5초마다 수신 fps/지연 출력\n\
             Miles_Desktop_Client --state-dir DIR  상태 폴더 (대시보드가 넘겨줌)\n\
             Miles_Desktop_Client --lang ko        창 제목의 언어 (ko zh ja en ru es de fr, 기본: 상태 폴더의 ui-lang)\n\n\
             단축키 ({HOTKEY_MODS} +): F 전체 화면, M 다음 모니터, S 소리 끄기/켜기, Q 종료",
            env!("CARGO_PKG_VERSION")
        );
        return;
    }

    let path = config_path(&args);
    if args.iter().any(|a| a == "--setup") {
        if !run_setup(&path) {
            std::process::exit(1);
        }
        println!("이제 Miles_Desktop_Client 를 실행하면 접속합니다.");
        return;
    }

    let env_key = std::env::var("MILES_KEY").ok().filter(|k| !k.trim().is_empty());
    let has_cli = arg_value(&args, "--host").is_some() && (arg_value(&args, "--key").is_some() || env_key.is_some());
    if !path.exists() && !has_cli && std::io::stdin().is_terminal() && !run_setup(&path) {
        std::process::exit(1);
    }
    let cfg = Config::load(&path).unwrap_or_default();

    let state_dir = arg_value(&args, "--state-dir")
        .map(PathBuf::from)
        .unwrap_or_else(miles_common::presence::default_state_dir);
    // 창 제목의 언어: --lang (대시보드가 넘겨줌) → 상태 폴더의 ui-lang → 한국어
    i18n::init(arg_value(&args, "--lang").as_deref(), &state_dir);

    let host = arg_value(&args, "--host").or_else(|| cfg.str("host").map(String::from)).unwrap_or_default();
    let key = arg_value(&args, "--key").or(env_key).or_else(|| cfg.str("key").map(String::from)).unwrap_or_default();
    let config_error = if host.is_empty() || key.is_empty() {
        Some(i18n::config_needed(&path.display()))
    } else {
        None
    };

    let opts = ClientOptions {
        host: net::normalize_addr(&host),
        key,
        keys: KeyOptions {
            command_as: if cfg.string_or("command_key", "win").eq_ignore_ascii_case("ctrl") {
                CommandAs::Ctrl
            } else {
                CommandAs::Win
            },
            right_command_hangul: cfg.bool_or("right_command_hangul", true),
            right_option_hanja: cfg.bool_or("right_option_hanja", false),
            solo_win: cfg!(windows),
        },
        scroll_speed: cfg.f64_or("scroll_speed", 1.0).clamp(0.05, 20.0),
        clipboard: cfg.bool_or("clipboard", true),
        audio: cfg.bool_or("audio", true) && !args.iter().any(|a| a == "--mute"),
        view_only: args.iter().any(|a| a == "--view-only"),
        auto_resolution: cfg.bool_or("auto_resolution", true) && !args.iter().any(|a| a == "--keep-resolution"),
        soft: args.iter().any(|a| a == "--soft"),
        fullscreen: args.iter().any(|a| a == "--fullscreen") || cfg.bool_or("fullscreen", false),
        capture_keys: cfg.bool_or("capture_system_keys", true),
        name: arg_value(&args, "--name").unwrap_or_default(),
        exit_on_fatal: args.iter().any(|a| a == "--exit-on-fatal"),
        stats: args.iter().any(|a| a == "--stats"),
        config_error,
        state_dir,
    };
    // 연결 창이 열려 있는 동안 이 기기의 호스트는 원격 제어를 받지 않는다 (common::presence)
    let _beacon = miles_common::presence::ClientBeacon::start(&opts.state_dir);

    #[allow(unused_mut)]
    let mut builder = EventLoop::<NetEvent>::with_user_event();
    #[cfg(target_os = "macos")]
    {
        use winit::platform::macos::{ActivationPolicy, EventLoopBuilderExtMacOS};
        // 기본 메뉴를 끄면 ⌘Q, ⌘H 등이 맥에서 가로채이지 않고 윈도우로 전달된다
        builder.with_activation_policy(ActivationPolicy::Regular).with_default_menu(false);
    }
    let event_loop = match builder.build() {
        Ok(el) => el,
        Err(e) => {
            eprintln!("이벤트 루프 생성 실패: {e}");
            std::process::exit(1);
        }
    };
    // winit 은 창이 활성인 동안 키보드·마우스의 '원시 입력'도 받도록 등록한다. 쓰지 않는 데다,
    // Windows 는 그런 창이 활성이면 키보드 훅(win.rs)을 부르지 않아서 키가 원격으로 가지 않는다
    event_loop.listen_device_events(DeviceEvents::Never);
    let mut app = App::new(opts, event_loop.create_proxy());
    if let Err(e) = event_loop.run_app(&mut app) {
        eprintln!("오류: {e}");
    }
}
