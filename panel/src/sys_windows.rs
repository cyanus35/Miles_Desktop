//! 대시보드의 Windows 전용 부분.

use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use tao::platform::windows::{IconExtWindows, WindowBuilderExtWindows, WindowExtWindows};
use tao::window::{Icon, Window, WindowBuilder};
use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS, HANDLE, HWND};
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::System::Ole::CF_UNICODETEXT;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Shell::{FOLDERID_LocalAppData, SHGetKnownFolderPath, ShellExecuteW, KF_FLAG_DEFAULT};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowW, IsIconic, SetForegroundWindow, ShowWindow, SW_HIDE, SW_RESTORE, SW_SHOWNORMAL,
};

use crate::{Paths, BASE, BASE_LIGHT, TITLE};

pub const OS: &str = "windows";
/// 이 OS 에서 호스트(이 기기 공유) 기능을 쓸 수 있는지
pub const HOST_SUPPORTED: bool = true;
const TASK_NAME: &str = "Miles Desktop Host";
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// 이미 열려 있으면 그 창을 앞으로 가져오고 true
pub fn focus_existing() -> bool {
    unsafe {
        let exists = match CreateMutexW(None, false, w!("Local\\MilesDesktopDashboard")) {
            Ok(_) => GetLastError() == ERROR_ALREADY_EXISTS,
            Err(_) => true,
        };
        if !exists {
            return false;
        }
        if let Ok(h) = FindWindowW(PCWSTR::null(), &HSTRING::from(TITLE)) {
            if IsIconic(h).as_bool() {
                let _ = ShowWindow(h, SW_RESTORE);
            }
            let _ = SetForegroundWindow(h);
        }
        true
    }
}

/// %LOCALAPPDATA%\Miles_Desktop (호스트가 상태 파일을 쓰는 곳)
pub fn default_state_dir() -> PathBuf {
    let local = unsafe {
        SHGetKnownFolderPath(&FOLDERID_LocalAppData, KF_FLAG_DEFAULT, None).ok().and_then(|p| {
            let s = p.to_string().ok();
            CoTaskMemFree(Some(p.0 as *const _));
            s.map(PathBuf::from)
        })
    };
    local
        .or_else(|| std::env::var_os("LOCALAPPDATA").map(PathBuf::from))
        .unwrap_or_else(std::env::temp_dir)
        .join("Miles_Desktop")
}

pub fn tailscale_command() -> Option<Command> {
    let pf = std::env::var_os("ProgramFiles").map(PathBuf::from).unwrap_or_else(|| "C:\\Program Files".into());
    let p = pf.join("Tailscale").join("tailscale.exe");
    if !p.exists() {
        return None;
    }
    let mut c = Command::new(p);
    c.creation_flags(CREATE_NO_WINDOW);
    Some(c)
}

pub fn computer_name() -> String {
    std::env::var("COMPUTERNAME").unwrap_or_default()
}

pub fn window_builder(b: WindowBuilder) -> WindowBuilder {
    let icon = Icon::from_resource(1, None).ok();
    b.with_window_icon(icon.clone()).with_taskbar_icon(icon)
}

pub fn webview_builder(b: wry::WebViewBuilder<'_>) -> wry::WebViewBuilder<'_> {
    use wry::WebViewBuilderExtWindows;
    b.with_browser_accelerator_keys(false).with_default_context_menus(false)
}

/// 제목 표시줄을 베이스 컬러로 (Windows 11). `light` = 라이트 테마
pub fn style_window(window: &Window, light: bool) {
    let rgb = |r: u8, g: u8, b: u8| -> u32 { r as u32 | (g as u32) << 8 | (b as u32) << 16 };
    let (caption, text, border) = if light {
        (rgb(BASE_LIGHT.0, BASE_LIGHT.1, BASE_LIGHT.2), rgb(0x17, 0x15, 0x1C), rgb(0xDD, 0xDB, 0xE3))
    } else {
        (rgb(BASE.0, BASE.1, BASE.2), rgb(0xF4, 0xF4, 0xF6), rgb(0x28, 0x23, 0x33))
    };
    unsafe {
        let h = HWND(window.hwnd() as *mut _);
        for (attr, val) in [(DWMWA_CAPTION_COLOR, caption), (DWMWA_TEXT_COLOR, text), (DWMWA_BORDER_COLOR, border)] {
            let _ = DwmSetWindowAttribute(h, attr, &val as *const u32 as *const _, 4);
        }
    }
}

pub fn copy_text(window: &Window, text: &str) {
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        if OpenClipboard(Some(HWND(window.hwnd() as *mut _))).is_err() {
            return;
        }
        let _ = EmptyClipboard();
        if let Ok(hg) = GlobalAlloc(GMEM_MOVEABLE, wide.len() * 2) {
            let p = GlobalLock(hg) as *mut u16;
            if !p.is_null() {
                std::ptr::copy_nonoverlapping(wide.as_ptr(), p, wide.len());
                let _ = GlobalUnlock(hg);
                let _ = SetClipboardData(CF_UNICODETEXT.0 as u32, Some(HANDLE(hg.0)));
            }
        }
        let _ = CloseClipboard();
    }
}

pub fn open_text_file(p: &Path) {
    unsafe {
        let arg = HSTRING::from(format!("\"{}\"", p.display()));
        ShellExecuteW(None, w!("open"), w!("notepad.exe"), &arg, PCWSTR::null(), SW_SHOWNORMAL);
    }
}

pub fn open_folder(p: &Path) {
    unsafe {
        ShellExecuteW(None, w!("open"), &HSTRING::from(p.as_os_str()), PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL);
    }
}

/// 실행 중이 아닌 호스트를 시작한다
pub fn start_host(paths: &Paths) {
    // 작업 스케줄러의 관리자 권한 작업은 UAC 없이 시작할 수 있다
    let ok = Command::new("schtasks")
        .args(["/Run", "/TN", TASK_NAME])
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .is_ok_and(|s| s.success());
    if ok {
        return;
    }
    // 작업이 없으면 직접 시작 (관리자 권한 요청 창이 뜰 수 있음)
    let hidden = paths.host_dir.join("Miles_Desktop_Host-hidden.cmd");
    unsafe {
        if hidden.exists() {
            let args = HSTRING::from(format!("/c \"{}\"", hidden.display()));
            ShellExecuteW(None, w!("runas"), w!("cmd.exe"), &args, &HSTRING::from(paths.host_dir.as_os_str()), SW_HIDE);
        } else {
            ShellExecuteW(
                None,
                w!("runas"),
                &HSTRING::from(paths.host_exe().as_os_str()),
                PCWSTR::null(),
                &HSTRING::from(paths.host_dir.as_os_str()),
                SW_HIDE,
            );
        }
    }
}

/// 연결 창(Miles_Desktop_Client) 실행 명령에 OS 별 설정을 더한다
pub fn prepare_client(_cmd: &mut Command) {}

/// 저장된 키 파일 권한 (Windows: 사용자 폴더라 그대로)
pub fn restrict_file(_p: &Path) {}
