//! 대시보드의 macOS 전용 부분.
//!
//! 앱 구조: Miles Desktop.app/Contents/MacOS/{Miles_Desktop, Miles_Desktop_Client, Miles_Desktop_Host}
//!
//! 호스트는 LaunchAgent(~/Library/LaunchAgents/local.milesdesktop.host.plist)로 실행한다:
//! 로그인하면 자동으로 시작되고, 비정상 종료되면 다시 시작된다. 켜기/끄기는 Windows 와 같은
//! 'host-disabled' 표시 파일로 한다 (호스트는 계속 실행되며 포트만 닫는다).

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;

use tao::window::{Window, WindowBuilder};

use crate::Paths;

pub const OS: &str = "macos";
/// 이 OS 에서 호스트(이 기기 공유) 기능을 쓸 수 있는지
pub const HOST_SUPPORTED: bool = true;
const AGENT_LABEL: &str = "local.milesdesktop.host";

/// 이미 실행 중이면 true (상태 폴더의 잠금 파일. 잠금은 프로세스가 끝날 때까지 유지)
pub fn focus_existing() -> bool {
    let dir = default_state_dir();
    let _ = std::fs::create_dir_all(&dir);
    let Ok(f) = std::fs::File::create(dir.join("dashboard.lock")) else { return false };
    match f.try_lock() {
        Ok(()) => {
            std::mem::forget(f);
            false
        }
        Err(_) => true,
    }
}

/// ~/Library/Application Support/Miles_Desktop (호스트와 같은 곳)
pub fn default_state_dir() -> PathBuf {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    home.join("Library").join("Application Support").join("Miles_Desktop")
}

pub fn tailscale_command() -> Option<Command> {
    let app = PathBuf::from("/Applications/Tailscale.app/Contents/MacOS/Tailscale");
    if app.exists() {
        return Some(Command::new(app));
    }
    for p in ["/usr/local/bin/tailscale", "/opt/homebrew/bin/tailscale"] {
        if Path::new(p).exists() {
            return Some(Command::new(p));
        }
    }
    None
}

/// 이 Mac 의 이름. 화면을 갱신할 때마다 부르므로 한 번만 알아낸다
pub fn computer_name() -> String {
    static NAME: OnceLock<String> = OnceLock::new();
    NAME.get_or_init(|| {
        Command::new("scutil")
            .args(["--get", "LocalHostName"])
            .output()
            .ok()
            .and_then(|o| String::from_utf8(o.stdout).ok())
            .map(|s| s.trim().to_string())
            .unwrap_or_default()
    })
    .clone()
}

pub fn window_builder(b: WindowBuilder) -> WindowBuilder {
    b
}

pub fn webview_builder(b: wry::WebViewBuilder<'_>) -> wry::WebViewBuilder<'_> {
    b
}

/// macOS: 제목 표시줄은 창 테마(set_theme)를 따른다
pub fn style_window(_window: &Window, _light: bool) {}

pub fn copy_text(_window: &Window, text: &str) {
    if let Ok(mut child) = Command::new("pbcopy").stdin(Stdio::piped()).spawn() {
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(text.as_bytes());
        }
        let _ = child.wait();
    }
}

pub fn open_text_file(p: &Path) {
    let _ = Command::new("open").arg("-t").arg(p).spawn();
}

pub fn open_folder(p: &Path) {
    let _ = Command::new("open").arg(p).spawn();
}

extern "C" {
    fn getuid() -> u32;
}

fn agent_plist_path() -> PathBuf {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    home.join("Library").join("LaunchAgents").join(format!("{AGENT_LABEL}.plist"))
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

fn agent_plist(paths: &Paths) -> String {
    let exe = xml_escape(&paths.host_exe().to_string_lossy());
    let dir = xml_escape(&paths.state_dir.to_string_lossy());
    let log = xml_escape(&paths.log().to_string_lossy());
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>{AGENT_LABEL}</string>
    <key>ProgramArguments</key>
    <array>
        <string>{exe}</string>
    </array>
    <key>WorkingDirectory</key>
    <string>{dir}</string>
    <key>RunAtLoad</key>
    <true/>
    <key>KeepAlive</key>
    <dict>
        <key>SuccessfulExit</key>
        <false/>
    </dict>
    <key>ThrottleInterval</key>
    <integer>10</integer>
    <key>ProcessType</key>
    <string>Interactive</string>
    <key>LimitLoadToSessionType</key>
    <string>Aqua</string>
    <key>StandardOutPath</key>
    <string>{log}</string>
    <key>StandardErrorPath</key>
    <string>{log}</string>
</dict>
</plist>
"#
    )
}

fn launchctl(args: &[&str]) -> bool {
    Command::new("/bin/launchctl")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// 대시보드가 직접 실행 (시험 모드 또는 LaunchAgent 등록 실패 시). 로그는 상태 폴더의 Miles_Desktop_Host.log
fn spawn_host(paths: &Paths) {
    let _ = std::fs::create_dir_all(&paths.state_dir);
    let log = std::fs::OpenOptions::new().create(true).append(true).open(paths.log());
    let mut cmd = Command::new(paths.host_exe());
    cmd.current_dir(&paths.state_dir).stdin(Stdio::null());
    if let Ok(f) = log {
        if let Ok(f2) = f.try_clone() {
            cmd.stdout(f2);
        }
        cmd.stderr(f);
    }
    let _ = cmd.spawn();
}

/// 실행 중이 아닌 호스트를 시작한다: LaunchAgent 를 등록(또는 갱신)하고 실행
pub fn start_host(paths: &Paths) {
    // 시험 모드(MILES_STATE_DIR): 설치된 호스트와 섞이지 않도록 LaunchAgent 를 건드리지 않는다
    if std::env::var_os("MILES_STATE_DIR").is_some() {
        spawn_host(paths);
        return;
    }
    let _ = std::fs::create_dir_all(&paths.state_dir);
    let plist = agent_plist_path();
    let content = agent_plist(paths);
    let changed = std::fs::read_to_string(&plist).ok().as_deref() != Some(content.as_str());
    if changed {
        if let Some(dir) = plist.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if std::fs::write(&plist, &content).is_err() {
            spawn_host(paths);
            return;
        }
    }
    let domain = format!("gui/{}", unsafe { getuid() });
    let target = format!("{domain}/{AGENT_LABEL}");
    let plist_s = plist.to_string_lossy().to_string();
    let mut loaded = launchctl(&["print", &target]);
    if loaded && changed {
        // 앱 위치가 바뀌었으면 새 설정으로 다시 등록
        launchctl(&["bootout", &target]);
        std::thread::sleep(std::time::Duration::from_millis(500));
        loaded = false;
    }
    if !loaded && !launchctl(&["bootstrap", &domain, &plist_s]) {
        // 예전 방식(load)도 시도하고, 그래도 안 되면 직접 실행
        if !launchctl(&["load", "-w", &plist_s]) {
            spawn_host(paths);
            return;
        }
    }
    launchctl(&["kickstart", &target]);
}

pub fn prepare_client(_cmd: &mut Command) {}

/// 저장된 접속 키 파일은 나만 읽을 수 있게
pub fn restrict_file(p: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o600));
}
