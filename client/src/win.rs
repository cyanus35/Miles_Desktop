//! Windows 클라이언트 전용 기능.
//!
//! 키보드: 창이 활성이고 연결 중이면 저수준 키보드 훅(WH_KEYBOARD_LL)으로 모든 키를 가로채
//! 원격으로 보낸다. 그래야 Win 키, Alt+Tab, Alt+F4, 한/영 키가 내 PC 가 아니라 원격 PC 에서 동작한다.
//! (Ctrl+Alt+Del 은 Windows 가 막아 두어서 가로챌 수 없다.)
//! Caps Lock / Num Lock / Scroll Lock 은 양쪽 표시등이 같도록 내 PC 에도 그대로 전달한다.
//!
//! 훅은 창이 활성인 동안에만 걸고, 활성이 될 때마다 새로 건다: 컴퓨터가 잠깐 멈칫하면 Windows 가 훅을
//! 말없이 풀어 버리기도 한다. 그래도 훅이 놓친 키는 창으로 오므로 거기서 보낸다 ([`let_through`])

use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, AtomicU8, Ordering};
use std::sync::{Mutex, OnceLock};

use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{
    GetCurrentThread, GetCurrentThreadId, SetThreadPriority, THREAD_PRIORITY_HIGHEST,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_CAPITAL};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GetForegroundWindow, GetMessageW, PeekMessageW, PostThreadMessageW, SetWindowsHookExW,
    UnhookWindowsHookEx, HC_ACTION, HHOOK, KBDLLHOOKSTRUCT, LLKHF_EXTENDED, MSG, PM_NOREMOVE, WH_KEYBOARD_LL, WM_APP,
    WM_KEYDOWN, WM_SYSKEYDOWN,
};
use winit::event_loop::EventLoopProxy;
use winit::keyboard::PhysicalKey;
use winit::platform::scancode::PhysicalKeyExtScancode;
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::Window;

use miles_common::winclip::WinClipboard;
use miles_common::{log, INPUT_MARK};

use crate::net::NetEvent;

/// 훅이 가로챈 키 하나
#[derive(Clone, Copy, Debug)]
pub struct RawKey {
    pub vk: u16,
    pub scan: u16,
    pub extended: bool,
    pub down: bool,
}

static ACTIVE: AtomicBool = AtomicBool::new(false);
static WINDOW: AtomicIsize = AtomicIsize::new(0);
static PROXY: OnceLock<Mutex<EventLoopProxy<NetEvent>>> = OnceLock::new();
/// 가로챈(원격으로 보낸) 눌림 상태. 떼기는 누름을 가로챈 키만 가로챈다
static HELD: Mutex<[bool; 256]> = Mutex::new([false; 256]);
/// 훅이 일부러 지나가게 둔 키의 수 (스캔코드별). 곧 창에도 온다
static PASSED: [AtomicU8; 256] = [const { AtomicU8::new(0) }; 256];
/// 훅을 걸고 푸는 스레드 (0 = 아직 없음)
static HOOK_THREAD: AtomicU32 = AtomicU32::new(0);

const VK_PASS_THROUGH: [u32; 3] = [0x14, 0x90, 0x91]; // Caps / Num / Scroll Lock
/// 키가 아니라 글자를 통째로 넣는 입력 (이모지 창, 음성 입력 등)
const VK_PACKET: u32 = 0xE7;

/// 원격으로 보낼 키인지. 화상 키보드나 키 바꾸기 프로그램이 넣은 키는 사용자의 입력이므로 보낸다.
/// 이 컴퓨터를 원격 제어하는 Miles Desktop 호스트가 넣은 키만 보내지 않는다
fn sendable(k: &KBDLLHOOKSTRUCT) -> bool {
    k.dwExtraInfo != INPUT_MARK && k.vkCode != VK_PACKET
}

unsafe extern "system" fn hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && ACTIVE.load(Ordering::Relaxed) {
        let k = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        let ours = unsafe { GetForegroundWindow() }.0 as isize == WINDOW.load(Ordering::Relaxed);
        let pass = || PASSED[(k.scanCode & 0xFF) as usize].fetch_add(1, Ordering::Relaxed);
        if ours && k.dwExtraInfo == INPUT_MARK {
            pass();
        } else if ours && sendable(k) {
            let down = matches!(wparam.0 as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
            let vk = (k.vkCode & 0xFF) as usize;
            let mut held = HELD.lock().unwrap();
            if down || held[vk] {
                held[vk] = down;
                drop(held);
                // AltGr 이 만들어내는 가짜 왼쪽 Ctrl(스캔코드 0x21D)은 보내지 않는다
                if k.scanCode & 0x200 == 0 {
                    let key = RawKey {
                        vk: vk as u16,
                        scan: (k.scanCode & 0xFF) as u16,
                        extended: k.flags.0 & LLKHF_EXTENDED.0 != 0,
                        down,
                    };
                    if let Some(p) = PROXY.get() {
                        let _ = p.lock().unwrap().send_event(NetEvent::LocalKey(key));
                    }
                }
                if !VK_PASS_THROUGH.contains(&(vk as u32)) {
                    return LRESULT(1);
                }
                pass();
            }
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

/// 훅을 맡은 스레드를 시작한다 (프로그램당 한 번)
pub fn start_key_hook(proxy: EventLoopProxy<NetEvent>, window: &Window) {
    WINDOW.store(hwnd_of(window), Ordering::Relaxed);
    if PROXY.set(Mutex::new(proxy)).is_err() {
        return;
    }
    let spawned = std::thread::Builder::new().name("key-hook".into()).spawn(|| unsafe {
        // 훅이 늦으면 이 컴퓨터의 모든 키 입력이 늦어진다
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
        let mut msg = MSG::default();
        // 메시지 큐를 만든 다음에 알린다: 그래야 set_capture 가 보내는 메시지를 받을 수 있다
        let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
        HOOK_THREAD.store(GetCurrentThreadId(), Ordering::SeqCst);
        let mut hook = None;
        update_hook(&mut hook);
        // 저수준 훅은 설치한 스레드가 메시지를 기다리는 동안 호출된다
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            if msg.message == WM_APP {
                update_hook(&mut hook);
            }
        }
    });
    if let Err(e) = spawned {
        log!("키보드 훅 스레드 시작 실패: {e}");
    }
}

/// 켜져 있으면 훅을 새로 걸고, 꺼져 있으면 푼다
unsafe fn update_hook(hook: &mut Option<HHOOK>) {
    unsafe {
        if let Some(h) = hook.take() {
            let _ = UnhookWindowsHookEx(h);
        }
        if ACTIVE.load(Ordering::SeqCst) {
            let hmod = GetModuleHandleW(None).ok().map(|h| HINSTANCE(h.0));
            match SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook_proc), hmod, 0) {
                Ok(h) => *hook = Some(h),
                Err(e) => log!("키보드 훅 설치 실패 (Win 키 등이 원격으로 가지 않습니다): {e}"),
            }
        }
    }
}

/// 키 가로채기를 켜고 끈다
pub fn set_capture(on: bool) {
    if ACTIVE.swap(on, Ordering::SeqCst) == on {
        return;
    }
    *HELD.lock().unwrap() = [false; 256];
    PASSED.iter().for_each(|p| p.store(0, Ordering::Relaxed));
    let thread = HOOK_THREAD.load(Ordering::SeqCst);
    if thread != 0 {
        let _ = unsafe { PostThreadMessageW(thread, WM_APP, WPARAM(0), LPARAM(0)) };
    }
}

/// 창으로 온 키가 훅이 일부러 지나가게 둔 키인지 (Lock 키는 이미 보냈고, 호스트가 넣은 키는 보내지 않는다).
/// 훅이 가로챈 키는 창까지 오지 않으므로, 그 밖의 키는 훅이 놓친 것이다
pub fn let_through(key: PhysicalKey) -> bool {
    let Some(scan) = key.to_scancode() else { return false };
    let passed = &PASSED[(scan & 0xFF) as usize];
    // 줄이는 곳은 창 스레드 한 곳뿐이라, 확인하고 빼는 사이에 0 이 되지 않는다
    let skip = passed.load(Ordering::Relaxed) > 0;
    if skip {
        passed.fetch_sub(1, Ordering::Relaxed);
    }
    skip
}

pub fn hwnd_of(window: &Window) -> isize {
    match window.window_handle().map(|h| h.as_raw()) {
        Ok(RawWindowHandle::Win32(h)) => h.hwnd.get(),
        _ => 0,
    }
}

pub fn caps_lock_on() -> bool {
    unsafe { GetKeyState(VK_CAPITAL.0 as i32) & 1 != 0 }
}

pub fn clipboard(hwnd: isize) -> WinClipboard {
    WinClipboard(HWND(hwnd as *mut _))
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::WindowsAndMessaging::LLKHF_INJECTED;

    #[test]
    fn keys_the_hook_let_through_are_skipped_once() {
        use winit::keyboard::KeyCode;
        let caps = PhysicalKey::Code(KeyCode::CapsLock);
        assert!(!let_through(caps)); // 훅이 놓친 키: 창에서 보낸다
        PASSED[0x3A].fetch_add(2, Ordering::Relaxed);
        assert!(!let_through(PhysicalKey::Code(KeyCode::KeyA)));
        assert!(let_through(caps) && let_through(caps) && !let_through(caps));
    }

    #[test]
    fn only_keys_of_the_host_stay_here() {
        let key = |vk: u32, injected: bool, extra: usize| {
            sendable(&KBDLLHOOKSTRUCT {
                vkCode: vk,
                scanCode: 0x1E,
                flags: if injected { LLKHF_INJECTED } else { Default::default() },
                time: 0,
                dwExtraInfo: extra,
            })
        };
        assert!(key(0x41, false, 0)); // 진짜 키보드
        assert!(key(0x41, true, 0)); // 화상 키보드, 키 바꾸기 프로그램
        assert!(!key(0x41, true, INPUT_MARK)); // Miles Desktop 호스트가 넣은 키
        assert!(!key(VK_PACKET, true, 0)); // 글자를 통째로 넣는 입력
    }
}
