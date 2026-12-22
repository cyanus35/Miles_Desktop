//! SendInput 기반 키보드/마우스 주입.
//!
//! - 키보드는 스캔코드로 주입 → 윈도우의 현재 자판 배열/한글 IME 가 그대로 해석
//! - 눌린 키/버튼을 추적해 연결 끊김·포커스 이탈 시 모두 떼어준다 (키 끼임 방지)

use std::collections::HashSet;
use std::mem::size_of;

use windows::Win32::Foundation::POINT;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYBD_EVENT_FLAGS,
    KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_SCANCODE, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_HWHEEL,
    MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE,
    MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL, MOUSEEVENTF_XDOWN,
    MOUSEEVENTF_XUP, MOUSEINPUT, MOUSE_EVENT_FLAGS, VIRTUAL_KEY, VK_CAPITAL,
};
use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;

use miles_common::proto::button;
use miles_common::INPUT_MARK;

use crate::types::{pointer_moved_away, Mapping};

#[derive(Default)]
pub struct Injector {
    keys: HashSet<(u16, bool)>,
    vks: HashSet<u16>,
    buttons: [bool; 5],
    pos: Option<Pos>,
}

/// 기기가 포인터를 놓은 자리
#[derive(Clone, Copy, PartialEq, Eq)]
struct Pos {
    /// 데스크톱 픽셀 좌표
    px: (i32, i32),
    /// SendInput 이 쓰는 0..65535 좌표
    norm: (i32, i32),
}

impl Pos {
    fn input(&self) -> INPUT {
        mouse_input(self.norm.0, self.norm.1, 0, MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK)
    }

    /// 그 뒤로 다른 누군가가 포인터를 움직였는지
    fn left(&self) -> bool {
        let mut p = POINT::default();
        unsafe { GetCursorPos(&mut p) }.is_ok() && pointer_moved_away(self.px, (p.x, p.y))
    }
}

fn send(inputs: &[INPUT]) {
    unsafe {
        SendInput(inputs, size_of::<INPUT>() as i32);
    }
}

fn key_input(scancode: u16, extended: bool, up: bool) -> INPUT {
    let mut flags = KEYEVENTF_SCANCODE;
    if extended {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    if up {
        flags |= KEYEVENTF_KEYUP;
    }
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT { wVk: VIRTUAL_KEY(0), wScan: scancode, dwFlags: flags, time: 0, dwExtraInfo: INPUT_MARK },
        },
    }
}

fn vk_input(vk: u16, up: bool) -> INPUT {
    // 한/영(0x15)·한자(0x19)는 한국어 키보드의 스캔코드도 함께 넣어준다
    let scan = match vk {
        0x15 => 0xF2,
        0x19 => 0xF1,
        _ => 0,
    };
    let mut flags = KEYBD_EVENT_FLAGS(0);
    if up {
        flags |= KEYEVENTF_KEYUP;
    }
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT { wVk: VIRTUAL_KEY(vk), wScan: scan, dwFlags: flags, time: 0, dwExtraInfo: INPUT_MARK },
        },
    }
}

fn mouse_input(dx: i32, dy: i32, data: u32, flags: MOUSE_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 { mi: MOUSEINPUT { dx, dy, mouseData: data, dwFlags: flags, time: 0, dwExtraInfo: INPUT_MARK } },
    }
}

impl Injector {
    pub fn key(&mut self, scancode: u16, extended: bool, down: bool) {
        if down {
            self.keys.insert((scancode, extended));
        } else {
            self.keys.remove(&(scancode, extended));
        }
        send(&[key_input(scancode, extended, !down)]);
    }

    pub fn virtual_key(&mut self, vk: u16, down: bool) {
        if down {
            self.vks.insert(vk);
        } else {
            self.vks.remove(&vk);
        }
        send(&[vk_input(vk, !down)]);
    }

    /// 호스트의 Caps Lock 상태를 `on` 으로 맞춘다.
    /// 맥에서 접속했는지: 윈도우에서는 어느 기기든 키를 자리 그대로 받는다
    pub fn set_client_mac(&mut self, _mac: bool) {}

    pub fn caps_lock(&mut self, on: bool) {
        let current = unsafe { GetKeyState(VK_CAPITAL.0 as i32) } & 1 != 0;
        if current != on {
            send(&[key_input(0x3A, false, false), key_input(0x3A, false, true)]);
        }
    }

    pub fn mouse_move(&mut self, map: &Mapping, x: u16, y: u16) {
        let pos = Pos { px: map.to_desktop(x, y), norm: map.normalize(x, y) };
        if self.pos == Some(pos) && !pos.left() {
            return;
        }
        self.pos = Some(pos);
        send(&[pos.input()]);
    }

    /// 버튼과 휠은 위치 없이 온다. 그사이 포인터가 다른 곳으로 옮겨졌으면 먼저 기기가 놓은 자리로 되돌린다
    fn put_back(&self) -> Vec<INPUT> {
        self.pos.filter(Pos::left).iter().map(Pos::input).collect()
    }

    pub fn mouse_button(&mut self, b: u8, down: bool) {
        let (flags, data) = match (b, down) {
            (button::LEFT, true) => (MOUSEEVENTF_LEFTDOWN, 0),
            (button::LEFT, false) => (MOUSEEVENTF_LEFTUP, 0),
            (button::RIGHT, true) => (MOUSEEVENTF_RIGHTDOWN, 0),
            (button::RIGHT, false) => (MOUSEEVENTF_RIGHTUP, 0),
            (button::MIDDLE, true) => (MOUSEEVENTF_MIDDLEDOWN, 0),
            (button::MIDDLE, false) => (MOUSEEVENTF_MIDDLEUP, 0),
            (button::BACK, true) => (MOUSEEVENTF_XDOWN, 1),
            (button::BACK, false) => (MOUSEEVENTF_XUP, 1),
            (button::FORWARD, true) => (MOUSEEVENTF_XDOWN, 2),
            (button::FORWARD, false) => (MOUSEEVENTF_XUP, 2),
            _ => return,
        };
        self.buttons[b as usize] = down;
        let mut inputs = self.put_back();
        inputs.push(mouse_input(0, 0, data, flags));
        send(&inputs);
    }

    pub fn wheel(&mut self, dx: i32, dy: i32) {
        if (dx, dy) == (0, 0) {
            return;
        }
        let mut inputs = self.put_back();
        if dy != 0 {
            inputs.push(mouse_input(0, 0, dy as u32, MOUSEEVENTF_WHEEL));
        }
        if dx != 0 {
            inputs.push(mouse_input(0, 0, dx as u32, MOUSEEVENTF_HWHEEL));
        }
        send(&inputs);
    }

    /// 눌려 있는 모든 키와 버튼을 뗀다.
    pub fn release_all(&mut self) {
        let mut inputs = Vec::new();
        for (sc, ext) in self.keys.drain() {
            inputs.push(key_input(sc, ext, true));
        }
        for vk in self.vks.drain() {
            inputs.push(vk_input(vk, true));
        }
        for (i, pressed) in self.buttons.iter_mut().enumerate() {
            if *pressed {
                *pressed = false;
                let (flags, data) = match i as u8 {
                    button::LEFT => (MOUSEEVENTF_LEFTUP, 0),
                    button::RIGHT => (MOUSEEVENTF_RIGHTUP, 0),
                    button::MIDDLE => (MOUSEEVENTF_MIDDLEUP, 0),
                    button::BACK => (MOUSEEVENTF_XUP, 1),
                    _ => (MOUSEEVENTF_XUP, 2),
                };
                inputs.push(mouse_input(0, 0, data, flags));
            }
        }
        if !inputs.is_empty() {
            send(&inputs);
        }
    }
}
