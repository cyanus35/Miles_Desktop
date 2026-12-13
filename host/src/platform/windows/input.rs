//! SendInput 기반 키보드/마우스 주입.
//!
//! - 키보드는 스캔코드로 주입 → 윈도우의 현재 자판 배열/한글 IME 가 그대로 해석
//! - 눌린 키/버튼을 추적해 연결 끊김·포커스 이탈 시 모두 떼어준다 (키 끼임 방지)

use std::collections::HashSet;
use std::mem::size_of;

use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYBD_EVENT_FLAGS,
    KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_SCANCODE, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_HWHEEL,
    MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE,
    MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL, MOUSEEVENTF_XDOWN,
    MOUSEEVENTF_XUP, MOUSEINPUT, MOUSE_EVENT_FLAGS, VIRTUAL_KEY, VK_CAPITAL,
};

use miles_common::proto::button;

use crate::types::Mapping;

#[derive(Default)]
pub struct Injector {
    keys: HashSet<(u16, bool)>,
    vks: HashSet<u16>,
    buttons: [bool; 5],
    last_pos: Option<(i32, i32)>,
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
            ki: KEYBDINPUT { wVk: VIRTUAL_KEY(0), wScan: scancode, dwFlags: flags, time: 0, dwExtraInfo: 0 },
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
        Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VIRTUAL_KEY(vk), wScan: scan, dwFlags: flags, time: 0, dwExtraInfo: 0 } },
    }
}

fn mouse_input(dx: i32, dy: i32, data: u32, flags: MOUSE_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 { mi: MOUSEINPUT { dx, dy, mouseData: data, dwFlags: flags, time: 0, dwExtraInfo: 0 } },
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
    pub fn caps_lock(&mut self, on: bool) {
        let current = unsafe { GetKeyState(VK_CAPITAL.0 as i32) } & 1 != 0;
        if current != on {
            send(&[key_input(0x3A, false, false), key_input(0x3A, false, true)]);
        }
    }

    pub fn mouse_move(&mut self, map: &Mapping, x: u16, y: u16) {
        let (nx, ny) = map.normalize(x, y);
        if self.last_pos == Some((nx, ny)) {
            return;
        }
        self.last_pos = Some((nx, ny));
        send(&[mouse_input(nx, ny, 0, MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK)]);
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
        send(&[mouse_input(0, 0, data, flags)]);
    }

    pub fn wheel(&mut self, dx: i32, dy: i32) {
        let mut inputs = Vec::with_capacity(2);
        if dy != 0 {
            inputs.push(mouse_input(0, 0, dy as u32, MOUSEEVENTF_WHEEL));
        }
        if dx != 0 {
            inputs.push(mouse_input(0, 0, dx as u32, MOUSEEVENTF_HWHEEL));
        }
        if !inputs.is_empty() {
            send(&inputs);
        }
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
