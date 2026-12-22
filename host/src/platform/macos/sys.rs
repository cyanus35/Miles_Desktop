//! macOS 시스템 기능: 권한 확인(화면 기록, 손쉬운 사용), 절전 방지(caffeinate), 중복 실행 확인 등.

use std::net::TcpListener;
use std::os::fd::AsRawFd;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};

use objc2::msg_send;
use objc2::rc::{autoreleasepool, Retained};
use objc2::runtime::{AnyClass, AnyObject};
use objc2_foundation::NSString;

use miles_common::presence::default_state_dir;

use super::ffi::*;

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    fn AXIsProcessTrustedWithOptions(options: CFDictionaryRef) -> bool;
    static kAXTrustedCheckOptionPrompt: CFStringRef;
    /// `psn`: 프로세스 번호의 위, 아래 32비트
    fn TransformProcessType(psn: *const [u32; 2], state: u32) -> i32;
}

/// Dock 에 나오지 않는 백그라운드 프로그램이라고 시스템에 알린다. 앱 번들 안에 있는 프로그램이라,
/// 알리지 않으면 화면을 보내는 동안 Dock 에 같은 아이콘이 하나 더 생겨서 계속 튀어 오른다
fn hide_from_dock() {
    const CURRENT_PROCESS: [u32; 2] = [0, 2];
    const UI_ELEMENT: u32 = 4;
    unsafe { TransformProcessType(&CURRENT_PROCESS, UI_ELEMENT) };
}

/// 프로그램 시작 시 한 번: Dock 아이콘을 없애고, App Nap 으로 타이머가 늦어지지 않게 한다
pub fn init_process() {
    hide_from_dock();
    autoreleasepool(|_| {
        let Some(cls) = AnyClass::get(c"NSProcessInfo") else { return };
        let info: Option<Retained<AnyObject>> = unsafe { msg_send![cls, processInfo] };
        let Some(info) = info else { return };
        // NSActivityUserInitiatedAllowingIdleSystemSleep | NSActivityLatencyCritical
        let options: u64 = (0x00FF_FFFF & !(1u64 << 20)) | 0xFF_0000_0000;
        let reason = NSString::from_str("Miles Desktop 호스트");
        let token: Option<Retained<AnyObject>> =
            unsafe { msg_send![&info, beginActivityWithOptions: options, reason: &*reason] };
        // 프로세스가 끝날 때까지 유지
        std::mem::forget(token);
    });
}

/// 현재 스레드를 사용자 상호작용 우선순위로 (입력 주입, 영상 스레드)
pub fn boost_thread() {
    // QOS_CLASS_USER_INTERACTIVE
    unsafe {
        pthread_set_qos_class_self_np(0x21, 0);
    }
}

/// 살아 있는 동안 잠자기/화면 꺼짐을 막는다 (`caffeinate -d -i -w <호스트 pid>`).
pub struct KeepAwake(Option<Child>);

impl KeepAwake {
    pub fn new() -> KeepAwake {
        // 화면이 꺼져 있으면 깨운다 (사용자 활동 알림)
        let _ = Command::new("/usr/bin/caffeinate")
            .args(["-u", "-t", "2"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map(|mut c| std::thread::spawn(move || c.wait()));
        let child = Command::new("/usr/bin/caffeinate")
            .args(["-d", "-i", "-w", &std::process::id().to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .ok();
        KeepAwake(child)
    }
}

impl Drop for KeepAwake {
    fn drop(&mut self) {
        if let Some(mut c) = self.0.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

/// 기본 설정 파일: 상태 폴더 (앱 번들 안에는 쓰지 않는다)
pub fn default_config_path() -> PathBuf {
    default_state_dir().join("Miles_Desktop_Host.conf")
}

#[repr(C)]
struct PollFd {
    fd: i32,
    events: i16,
    revents: i16,
}

extern "C" {
    fn poll(fds: *mut PollFd, count: u32, timeout_ms: i32) -> i32;
}

/// 새 접속이 올 때까지 최대 `timeout_ms` 동안 잠든다. 접속이 왔으면 true (오류일 때도: 이유는 accept 가 알려 준다)
pub fn wait_incoming(l: &TcpListener, timeout_ms: i32) -> bool {
    const POLLIN: i16 = 1;
    let mut p = PollFd { fd: l.as_raw_fd(), events: POLLIN, revents: 0 };
    unsafe { poll(&mut p, 1, timeout_ms) != 0 }
}

/// 상태 폴더의 잠금 파일로 중복 실행을 막는다 (잠금은 프로세스가 끝날 때까지 유지)
pub fn already_running() -> bool {
    let dir = default_state_dir();
    let _ = std::fs::create_dir_all(&dir);
    let Ok(f) = std::fs::File::create(dir.join("host.lock")) else { return false };
    match f.try_lock() {
        Ok(()) => {
            std::mem::forget(f);
            false
        }
        Err(_) => true,
    }
}

/// 손쉬운 사용 권한 (없으면 시스템 권한 창을 띄운다)
pub fn accessibility_trusted(prompt: bool) -> bool {
    unsafe {
        let value = if prompt { kCFBooleanTrue } else { kCFBooleanFalse };
        let opts = cf_dict(&[(kAXTrustedCheckOptionPrompt, value)]);
        let ok = AXIsProcessTrustedWithOptions(opts);
        CFRelease(opts);
        ok
    }
}

/// 권한이 없어서 일부 기능이 안 될 때 시작 화면에 보여줄 안내. 처음 한 번은 권한 창도 띄운다.
pub fn permission_warnings() -> Vec<String> {
    let mut w = Vec::new();
    if !super::capture::screen_access(true) {
        w.push("화면 기록 권한이 없습니다 → 화면을 보낼 수 없습니다.".into());
        w.push("  시스템 설정 → 개인정보 보호 및 보안 → 화면 및 시스템 오디오 녹음 → Miles Desktop 켜기".into());
    }
    if !accessibility_trusted(true) {
        w.push("손쉬운 사용 권한이 없습니다 → 키보드/마우스 입력이 전달되지 않습니다.".into());
        w.push("  시스템 설정 → 개인정보 보호 및 보안 → 손쉬운 사용 → Miles Desktop 켜기".into());
    }
    if !w.is_empty() {
        w.push("  권한을 켠 뒤 호스트를 다시 시작하세요 (대시보드에서 공유 끄기 → 켜기는 재시작이 아님:".into());
        w.push("  launchctl kickstart -k gui/$(id -u)/local.milesdesktop.host)".into());
    }
    w
}

/// 맨 앞에 있는 앱의 번들 이름 (예: com.apple.Terminal).
/// NSWorkspace 의 frontmostApplication 은 실행 루프가 없는 프로그램에서는 바뀌지 않아서, 맨 위에 있는 창의 주인을 찾는다
pub fn front_app() -> Option<String> {
    const ON_SCREEN_ONLY: u32 = 1;
    const EXCLUDE_DESKTOP: u32 = 1 << 4;
    autoreleasepool(|_| unsafe {
        let list = CGWindowListCopyWindowInfo(ON_SCREEN_ONLY | EXCLUDE_DESKTOP, 0);
        if list.is_null() {
            return None;
        }
        // 위에 있는 창부터 차례로 들어 있다. 층(layer) 0 = 보통 창 (메뉴 막대나 Dock 은 더 높은 층)
        let owner = (0..CFArrayGetCount(list)).find_map(|i| {
            let window = CFArrayGetValueAtIndex(list, i);
            let number = |key| cf_number_i64(CFDictionaryGetValue(window, key));
            number(kCGWindowOwnerPID).filter(|_| number(kCGWindowLayer) == Some(0))
        });
        CFRelease(list);
        let cls = AnyClass::get(c"NSRunningApplication")?;
        let app: Option<Retained<AnyObject>> =
            msg_send![cls, runningApplicationWithProcessIdentifier: owner? as i32];
        let id: Option<Retained<NSString>> = msg_send![&app?, bundleIdentifier];
        id.map(|s| s.to_string())
    })
}

/// 시스템 설정 > 일반 > 공유 에 보이는 컴퓨터 이름
pub fn host_name() -> String {
    Command::new("scutil")
        .args(["--get", "ComputerName"])
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Mac".into())
}

/// 로그(launchd 가 덧붙이기 모드로 연 표준 출력)가 너무 커지면 마지막 부분만 .old.log 로 남기고 비운다.
/// 덧붙이기 모드라 길이를 0 으로 줄여도 이후 기록은 처음부터 이어진다.
pub fn trim_log(state_dir: &std::path::Path) {
    use std::io::{Read, Seek, SeekFrom};
    const LIMIT: u64 = 4 * 1024 * 1024;
    const KEEP: u64 = 256 * 1024;
    let path = state_dir.join("Miles_Desktop_Host.log");
    let Ok(mut f) = std::fs::OpenOptions::new().read(true).write(true).open(&path) else { return };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    if len <= LIMIT {
        return;
    }
    let mut tail = Vec::with_capacity(KEEP as usize);
    if f.seek(SeekFrom::Start(len - KEEP)).is_ok() && f.by_ref().take(KEEP).read_to_end(&mut tail).is_ok() {
        let _ = std::fs::write(state_dir.join("Miles_Desktop_Host.old.log"), &tail);
    }
    let _ = f.set_len(0);
}
