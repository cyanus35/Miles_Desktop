//! Windows 클라이언트 전용 기능.
//!
//! 키보드: 창이 활성이고 연결 중이면 저수준 키보드 훅(WH_KEYBOARD_LL)으로 모든 키를 가로채
//! 원격으로 보낸다. 그래야 Win 키, Alt+Tab, Alt+F4, 한/영 키가 내 PC 가 아니라 원격 PC 에서 동작한다.
//! (Ctrl+Alt+Del 은 Windows 가 막아 두어서 가로챌 수 없다.)
//! Caps Lock / Num Lock / Scroll Lock 은 양쪽 표시등이 같도록 내 PC 에도 그대로 전달한다.

use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Mutex, OnceLock};

use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_HIGHEST};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_CAPITAL};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetForegroundWindow, GetMessageW, SetWindowsHookExW, TranslateMessage,
    HC_ACTION, KBDLLHOOKSTRUCT, LLKHF_EXTENDED, MSG, WH_KEYBOARD_LL, WM_KEYDOWN, WM_SYSKEYDOWN,
};
use winit::event_loop::EventLoopProxy;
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
        if ours && sendable(k) {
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
            }
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

/// 훅 스레드를 시작한다 (프로그램당 한 번)
pub fn start_key_hook(proxy: EventLoopProxy<NetEvent>, window: &Window) {
    WINDOW.store(hwnd_of(window), Ordering::Relaxed);
    if PROXY.set(Mutex::new(proxy)).is_err() {
        return;
    }
    let spawned = std::thread::Builder::new().name("key-hook".into()).spawn(|| unsafe {
        // 훅이 늦으면 이 컴퓨터의 모든 키 입력이 늦어진다
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
        let hmod = GetModuleHandleW(None).ok().map(|h| HINSTANCE(h.0));
        if let Err(e) = SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook_proc), hmod, 0) {
            log!("키보드 훅 설치 실패 (Win 키 등이 원격으로 가지 않습니다): {e}");
            return;
        }
        // 저수준 훅은 설치한 스레드의 메시지 루프에서 호출된다
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    });
    if let Err(e) = spawned {
        log!("키보드 훅 스레드 시작 실패: {e}");
    }
}

/// 키 가로채기를 켜고 끈다. 끌 때 눌림 기록을 지운다
pub fn set_capture(on: bool) {
    let was = ACTIVE.swap(on, Ordering::Relaxed);
    if was && !on {
        *HELD.lock().unwrap() = [false; 256];
    }
}

pub fn capturing() -> bool {
    ACTIVE.load(Ordering::Relaxed) && PROXY.get().is_some()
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
