//! 키보드 → Windows 스캔코드 변환.
//!
//! - macOS: winit 물리 키코드 → 스캔코드 (map_key)
//! - Windows: 저수준 훅이 준 가상 키/스캔코드를 거의 그대로 (map_raw)
//!
//! 물리 키 위치 기준으로 보내므로 내 컴퓨터의 입력 소스(한글/영문)와 상관없이
//! 원격 PC 의 자판 배열·IME 가 그대로 해석한다.

use winit::keyboard::KeyCode;

/// Command 키를 윈도우의 무엇으로 보낼지.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommandAs {
    /// ⌘ → Windows 키 (물리 배치 그대로, 기본값)
    Win,
    /// ⌘ → Ctrl (맥처럼 ⌘C/⌘V 로 복사/붙여넣기)
    Ctrl,
}

#[derive(Clone, Copy, Debug)]
pub struct KeyOptions {
    pub command_as: CommandAs,
    /// 오른쪽 ⌘ = 한/영 전환
    pub right_command_hangul: bool,
    /// 오른쪽 ⌥ = 한자
    pub right_option_hanja: bool,
    /// Windows 키를 혼자 눌렀다 떼면 원격 시작 메뉴를 연다 (Windows 클라이언트).
    /// false 면 다른 키와 함께 눌릴 때만 보낸다 (맥: ⌘ 단독 입력 무시)
    pub solo_win: bool,
}

/// 변환 결과
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mapped {
    /// (스캔코드, 확장키 여부)
    Scan(u16, bool),
    /// 가상 키코드 (한/영 0x15, 한자 0x19)
    Vk(u16),
    /// Windows 키: 다른 키와 함께 눌릴 때만 전송 (⌘+Space 등 맥 단축키 오작동 방지)
    LazyWin(u16),
    Ignore,
}

pub const VK_HANGUL: u16 = 0x15;
pub const VK_HANJA: u16 = 0x19;
#[cfg(any(windows, test))]
const VK_PAUSE: u16 = 0x13;
#[cfg(any(windows, test))]
const VK_NUMLOCK: u16 = 0x90;
#[cfg(any(windows, test))]
const VK_RSHIFT: u16 = 0xA1;

/// Windows 저수준 훅의 키 → 보낼 값.
#[cfg(any(windows, test))]
pub fn map_raw(vk: u16, scan: u16, extended: bool) -> Mapped {
    match vk {
        VK_HANGUL => Mapped::Vk(VK_HANGUL),
        VK_HANJA => Mapped::Vk(VK_HANJA),
        0x5B => Mapped::LazyWin(0x5B),
        0x5C => Mapped::LazyWin(0x5C),
        // Pause 는 스캔코드가 특이해서(E1 1D 45) 가상 키로 보낸다
        VK_PAUSE => Mapped::Vk(VK_PAUSE),
        // 훅은 이 둘을 확장 키라고 알려 주지만 스캔코드로는 확장 키가 아니다. 그대로 보내면 원격에서 무시된다
        VK_RSHIFT => Mapped::Scan(0x36, false),
        VK_NUMLOCK => Mapped::Scan(0x45, false),
        _ if scan == 0 => Mapped::Vk(vk),
        _ => Mapped::Scan(scan, extended),
    }
}

pub fn map_key(code: KeyCode, o: &KeyOptions) -> Mapped {
    match code {
        KeyCode::SuperLeft => match o.command_as {
            CommandAs::Win => Mapped::LazyWin(0x5B),
            CommandAs::Ctrl => Mapped::Scan(0x1D, false),
        },
        KeyCode::SuperRight => {
            if o.right_command_hangul {
                Mapped::Vk(VK_HANGUL)
            } else {
                match o.command_as {
                    CommandAs::Win => Mapped::LazyWin(0x5C),
                    CommandAs::Ctrl => Mapped::Scan(0x1D, true),
                }
            }
        }
        KeyCode::AltRight if o.right_option_hanja => Mapped::Vk(VK_HANJA),
        KeyCode::Lang1 => Mapped::Vk(VK_HANGUL),
        KeyCode::Lang2 => Mapped::Vk(VK_HANJA),
        _ => match scancode(code) {
            Some((sc, ext)) => Mapped::Scan(sc, ext),
            None => Mapped::Ignore,
        },
    }
}

/// PC/AT 스캔코드 세트 1. (스캔코드, E0 확장 여부)
pub fn scancode(code: KeyCode) -> Option<(u16, bool)> {
    use KeyCode::*;
    let n = |sc: u16| Some((sc, false));
    let e = |sc: u16| Some((sc, true));
    match code {
        Escape => n(0x01),
        Digit1 => n(0x02),
        Digit2 => n(0x03),
        Digit3 => n(0x04),
        Digit4 => n(0x05),
        Digit5 => n(0x06),
        Digit6 => n(0x07),
        Digit7 => n(0x08),
        Digit8 => n(0x09),
        Digit9 => n(0x0A),
        Digit0 => n(0x0B),
        Minus => n(0x0C),
        Equal => n(0x0D),
        Backspace => n(0x0E),
        Tab => n(0x0F),
        KeyQ => n(0x10),
        KeyW => n(0x11),
        KeyE => n(0x12),
        KeyR => n(0x13),
        KeyT => n(0x14),
        KeyY => n(0x15),
        KeyU => n(0x16),
        KeyI => n(0x17),
        KeyO => n(0x18),
        KeyP => n(0x19),
        BracketLeft => n(0x1A),
        BracketRight => n(0x1B),
        Enter => n(0x1C),
        ControlLeft => n(0x1D),
        KeyA => n(0x1E),
        KeyS => n(0x1F),
        KeyD => n(0x20),
        KeyF => n(0x21),
        KeyG => n(0x22),
        KeyH => n(0x23),
        KeyJ => n(0x24),
        KeyK => n(0x25),
        KeyL => n(0x26),
        Semicolon => n(0x27),
        Quote => n(0x28),
        Backquote => n(0x29),
        ShiftLeft => n(0x2A),
        Backslash => n(0x2B),
        KeyZ => n(0x2C),
        KeyX => n(0x2D),
        KeyC => n(0x2E),
        KeyV => n(0x2F),
        KeyB => n(0x30),
        KeyN => n(0x31),
        KeyM => n(0x32),
        Comma => n(0x33),
        Period => n(0x34),
        Slash => n(0x35),
        ShiftRight => n(0x36),
        NumpadMultiply => n(0x37),
        AltLeft => n(0x38),
        Space => n(0x39),
        CapsLock => n(0x3A),
        F1 => n(0x3B),
        F2 => n(0x3C),
        F3 => n(0x3D),
        F4 => n(0x3E),
        F5 => n(0x3F),
        F6 => n(0x40),
        F7 => n(0x41),
        F8 => n(0x42),
        F9 => n(0x43),
        F10 => n(0x44),
        NumLock => n(0x45),
        ScrollLock => n(0x46),
        Numpad7 => n(0x47),
        Numpad8 => n(0x48),
        Numpad9 => n(0x49),
        NumpadSubtract => n(0x4A),
        Numpad4 => n(0x4B),
        Numpad5 => n(0x4C),
        Numpad6 => n(0x4D),
        NumpadAdd => n(0x4E),
        Numpad1 => n(0x4F),
        Numpad2 => n(0x50),
        Numpad3 => n(0x51),
        Numpad0 => n(0x52),
        NumpadDecimal => n(0x53),
        IntlBackslash => n(0x56),
        F11 => n(0x57),
        F12 => n(0x58),
        NumpadEqual => n(0x59),
        F13 => n(0x64),
        F14 => n(0x65),
        F15 => n(0x66),
        F16 => n(0x67),
        F17 => n(0x68),
        F18 => n(0x69),
        F19 => n(0x6A),
        F20 => n(0x6B),
        F21 => n(0x6C),
        F22 => n(0x6D),
        F23 => n(0x6E),
        F24 => n(0x76),
        IntlRo => n(0x73),
        IntlYen => n(0x7D),
        NumpadComma => n(0x7E),
        NumpadEnter => e(0x1C),
        ControlRight => e(0x1D),
        NumpadDivide => e(0x35),
        PrintScreen => e(0x37),
        AltRight => e(0x38),
        Home => e(0x47),
        ArrowUp => e(0x48),
        PageUp => e(0x49),
        ArrowLeft => e(0x4B),
        ArrowRight => e(0x4D),
        End => e(0x4F),
        ArrowDown => e(0x50),
        PageDown => e(0x51),
        Insert => e(0x52),
        Delete => e(0x53),
        SuperLeft => e(0x5B),
        SuperRight => e(0x5C),
        ContextMenu => e(0x5D),
        AudioVolumeMute => e(0x20),
        AudioVolumeDown => e(0x2E),
        AudioVolumeUp => e(0x30),
        MediaPlayPause => e(0x22),
        MediaTrackNext => e(0x19),
        MediaTrackPrevious => e(0x10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OPTS: KeyOptions =
        KeyOptions { command_as: CommandAs::Win, right_command_hangul: true, right_option_hanja: false, solo_win: false };

    #[test]
    fn letters_and_arrows() {
        assert_eq!(map_key(KeyCode::KeyA, &OPTS), Mapped::Scan(0x1E, false));
        assert_eq!(map_key(KeyCode::ArrowLeft, &OPTS), Mapped::Scan(0x4B, true));
        assert_eq!(map_key(KeyCode::Delete, &OPTS), Mapped::Scan(0x53, true));
    }

    #[test]
    fn command_mapping() {
        assert_eq!(map_key(KeyCode::SuperLeft, &OPTS), Mapped::LazyWin(0x5B));
        assert_eq!(map_key(KeyCode::SuperRight, &OPTS), Mapped::Vk(VK_HANGUL));
        let ctrl =
            KeyOptions { command_as: CommandAs::Ctrl, right_command_hangul: false, right_option_hanja: true, solo_win: false };
        assert_eq!(map_key(KeyCode::SuperLeft, &ctrl), Mapped::Scan(0x1D, false));
        assert_eq!(map_key(KeyCode::SuperRight, &ctrl), Mapped::Scan(0x1D, true));
        assert_eq!(map_key(KeyCode::AltRight, &ctrl), Mapped::Vk(VK_HANJA));
    }

    #[test]
    fn raw_windows_keys() {
        assert_eq!(map_raw(0x41, 0x1E, false), Mapped::Scan(0x1E, false)); // A
        assert_eq!(map_raw(0x25, 0x4B, true), Mapped::Scan(0x4B, true)); // ←
        assert_eq!(map_raw(0x15, 0x72, false), Mapped::Vk(VK_HANGUL)); // 한/영
        assert_eq!(map_raw(0x15, 0x38, true), Mapped::Vk(VK_HANGUL)); // 오른쪽 Alt 를 한/영으로 쓰는 자판
        assert_eq!(map_raw(0x5B, 0x5B, true), Mapped::LazyWin(0x5B));
        assert_eq!(map_raw(0x13, 0x45, false), Mapped::Vk(0x13)); // Pause
        // 훅이 확장 키라고 알려 주는 오른쪽 Shift 와 Num Lock
        assert_eq!(map_raw(0xA1, 0x36, true), Mapped::Scan(0x36, false));
        assert_eq!(map_raw(0x90, 0x45, true), Mapped::Scan(0x45, false));
        assert_eq!(map_key(KeyCode::NumLock, &OPTS), Mapped::Scan(0x45, false));
        assert_eq!(map_raw(0xAD, 0, false), Mapped::Vk(0xAD)); // 스캔코드 없는 미디어 키
    }

    #[test]
    fn all_letters_unique() {
        use std::collections::HashSet;
        let codes = [
            KeyCode::KeyA, KeyCode::KeyB, KeyCode::KeyC, KeyCode::KeyD, KeyCode::KeyE, KeyCode::KeyF, KeyCode::KeyG,
            KeyCode::KeyH, KeyCode::KeyI, KeyCode::KeyJ, KeyCode::KeyK, KeyCode::KeyL, KeyCode::KeyM, KeyCode::KeyN,
            KeyCode::KeyO, KeyCode::KeyP, KeyCode::KeyQ, KeyCode::KeyR, KeyCode::KeyS, KeyCode::KeyT, KeyCode::KeyU,
            KeyCode::KeyV, KeyCode::KeyW, KeyCode::KeyX, KeyCode::KeyY, KeyCode::KeyZ,
        ];
        let set: HashSet<_> = codes.iter().map(|c| scancode(*c).unwrap()).collect();
        assert_eq!(set.len(), 26);
    }
}
