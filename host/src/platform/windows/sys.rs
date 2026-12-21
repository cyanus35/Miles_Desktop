//! Windows 시스템 기능: 프로세스 설정, 절전 방지, 상태 폴더, 중복 실행 확인 등.

use std::net::TcpListener;
use std::os::windows::io::AsRawSocket;
use std::path::PathBuf;
use std::process::Command;

use windows::core::w;
use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE};
use windows::Win32::Networking::WinSock::{WSAPoll, POLLRDNORM, SOCKET, WSAPOLLFD};
use windows::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::Power::{SetThreadExecutionState, ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED};
use windows::Win32::System::Threading::{
    CreateMutexW, GetCurrentProcess, GetCurrentThread, OpenProcessToken, SetPriorityClass, SetThreadPriority,
    ABOVE_NORMAL_PRIORITY_CLASS, THREAD_PRIORITY_HIGHEST,
};
use windows::Win32::UI::HiDpi::{SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
use windows::Win32::UI::Input::KeyboardAndMouse::{SendInput, INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_MOVE, MOUSEINPUT};
use windows::Win32::UI::Shell::{FOLDERID_LocalAppData, SHGetKnownFolderPath, KF_FLAG_DEFAULT};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// 프로그램 시작 시 한 번
pub fn init_process() {
    unsafe {
        // 물리 픽셀 좌표 사용 (화면 배율 150% 등에서도 마우스 위치가 정확하도록)
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = SetPriorityClass(GetCurrentProcess(), ABOVE_NORMAL_PRIORITY_CLASS);
    }
}

/// 현재 스레드 우선순위를 높인다 (입력 주입, 영상 스레드)
pub fn boost_thread() {
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
    }
}

/// 살아 있는 동안 절전/화면 꺼짐(→ 잠금화면)을 막는다. 만든 스레드에서 없애야 한다.
pub struct KeepAwake(());

impl KeepAwake {
    pub fn new() -> KeepAwake {
        unsafe {
            SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED);
        }
        wake_display();
        KeepAwake(())
    }
}

/// 꺼져 있는 화면을 켠다: 마우스를 0만큼 움직이는 입력을 보낸다 (포인터는 그대로).
/// 화면이 꺼져 있으면 그림이 오지 않는데, 위의 절전 방지는 켜져 있는 화면을 지킬 뿐 꺼진 화면을 켜지는 못한다
fn wake_display() {
    let mi = MOUSEINPUT { dx: 0, dy: 0, mouseData: 0, dwFlags: MOUSEEVENTF_MOVE, time: 0, dwExtraInfo: miles_common::INPUT_MARK };
    let input = INPUT { r#type: INPUT_MOUSE, Anonymous: INPUT_0 { mi } };
    unsafe {
        SendInput(&[input], std::mem::size_of::<INPUT>() as i32);
    }
}

impl Drop for KeepAwake {
    fn drop(&mut self) {
        unsafe {
            SetThreadExecutionState(ES_CONTINUOUS);
        }
    }
}

/// 작업 스케줄러로 실행되면 LOCALAPPDATA 환경 변수가 없을 수 있으므로 Windows 에 직접 묻는다.
fn local_appdata() -> Option<PathBuf> {
    unsafe {
        let p = SHGetKnownFolderPath(&FOLDERID_LocalAppData, KF_FLAG_DEFAULT, None).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        s.map(PathBuf::from)
    }
}

/// 대시보드와 주고받는 상태 폴더 (%LOCALAPPDATA%\Miles_Desktop)
pub fn default_state_dir() -> PathBuf {
    local_appdata()
        .or_else(|| std::env::var_os("LOCALAPPDATA").map(PathBuf::from))
        .unwrap_or_else(crate::platform::exe_dir)
        .join("Miles_Desktop")
}

/// 기본 설정 파일: 실행 파일 옆 (설치 폴더)
pub fn default_config_path() -> PathBuf {
    crate::platform::exe_dir().join("Miles_Desktop_Host.conf")
}

/// 새 접속이 올 때까지 최대 `timeout_ms` 동안 잠든다. 접속이 왔으면 true (오류일 때도: 이유는 accept 가 알려 준다)
pub fn wait_incoming(l: &TcpListener, timeout_ms: i32) -> bool {
    let mut p = WSAPOLLFD { fd: SOCKET(l.as_raw_socket() as usize), events: POLLRDNORM, revents: Default::default() };
    unsafe { WSAPoll(&mut p, 1, timeout_ms) != 0 }
}

/// 같은 사용자 세션에서 Miles_Desktop_Host 가 이미 실행 중인지 (이름 있는 뮤텍스로 확인).
pub fn already_running() -> bool {
    unsafe {
        match CreateMutexW(None, false, w!("Local\\MilesDesktopHost")) {
            // 핸들은 프로세스가 끝날 때까지 열어 둔다
            Ok(h) => {
                if GetLastError() == ERROR_ALREADY_EXISTS {
                    let _ = CloseHandle(h);
                    true
                } else {
                    false
                }
            }
            // 관리자 권한으로 실행 중인 다른 인스턴스의 뮤텍스는 접근 거부로 보인다
            Err(_) => true,
        }
    }
}

fn is_elevated() -> bool {
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let mut elev = TOKEN_ELEVATION::default();
        let mut len = 0u32;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            Some(&mut elev as *mut _ as *mut _),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut len,
        )
        .is_ok();
        let _ = CloseHandle(token);
        ok && elev.TokenIsElevated != 0
    }
}

/// 권한이 부족해서 일부 기능이 안 될 때 시작 화면에 보여줄 안내
pub fn permission_warnings() -> Vec<String> {
    if is_elevated() {
        return Vec::new();
    }
    vec![
        "관리자 권한이 아닙니다. 관리자 권한으로 실행된 창(관리자 PowerShell,".into(),
        "  작업 관리자 등)에는 키보드/마우스 입력이 전달되지 않습니다.".into(),
        "  → Miles_Desktop_Host.exe 를 '관리자 권한으로 실행' 하거나 install-autostart.ps1 사용".into(),
    ]
}

/// 다른 기기에 보여줄 이 컴퓨터 이름
pub fn host_name() -> String {
    std::env::var("COMPUTERNAME").unwrap_or_else(|_| "Windows".into())
}

/// `tailscale` 명령 (설치되어 있지 않으면 None). 콘솔 창이 뜨지 않게 실행한다.
pub fn tailscale_command() -> Option<Command> {
    use std::os::windows::process::CommandExt;
    let exe = std::env::var_os("ProgramFiles")
        .map(PathBuf::from)
        .unwrap_or_else(|| "C:\\Program Files".into())
        .join("Tailscale")
        .join("tailscale.exe");
    if !exe.exists() {
        return None;
    }
    let mut c = Command::new(exe);
    c.creation_flags(CREATE_NO_WINDOW);
    Some(c)
}
