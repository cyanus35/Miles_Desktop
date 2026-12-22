//! 윈도우에서 맥에 접속했을 때, 손에 익은 윈도우 단축키가 맥에서도 같은 일을 하도록 키를 바꾼다.
//!
//! - Ctrl 은 ⌘ 가 된다: Ctrl+C → ⌘C(복사), Ctrl+클릭 → ⌘클릭(여러 개 고르기)
//! - 맥에서 다른 키를 쓰는 것은 그 키로: Ctrl+← → ⌥←(단어 단위), Ctrl+Tab → ⌃Tab(다음 탭), Alt+Tab → ⌘Tab(앱 전환)
//! - 터미널에서는 Ctrl+C 가 '멈추기'이므로 Ctrl 을 그대로 두고, Ctrl+V 와 Ctrl+Shift+글자만 ⌘ 로 바꾼다
//! - 오른쪽 Ctrl 은 늘 맥의 control 이다
//!
//! 맥에서 접속했으면 아무것도 바꾸지 않는다. 시스템 호출이 없어 어디서나 시험할 수 있다.

use std::collections::HashMap;

// 맥의 키 번호 (kVK_*)
pub const VK_RCOMMAND: u16 = 0x36;
pub const VK_COMMAND: u16 = 0x37;
pub const VK_SHIFT: u16 = 0x38;
pub const VK_CAPS: u16 = 0x39;
pub const VK_OPTION: u16 = 0x3A;
pub const VK_CONTROL: u16 = 0x3B;
pub const VK_RSHIFT: u16 = 0x3C;
pub const VK_ROPTION: u16 = 0x3D;
pub const VK_RCONTROL: u16 = 0x3E;
pub const VK_SPACE: u16 = 0x31;
pub const VK_RETURN: u16 = 0x24;
const VK_TAB: u16 = 0x30;
const VK_GRAVE: u16 = 0x32;
const VK_BACKSPACE: u16 = 0x33;
const VK_ESCAPE: u16 = 0x35;
const VK_HOME: u16 = 0x73;
const VK_PAGE_UP: u16 = 0x74;
const VK_DELETE: u16 = 0x75;
const VK_END: u16 = 0x77;
const VK_PAGE_DOWN: u16 = 0x79;
const VK_LEFT: u16 = 0x7B;
const VK_RIGHT: u16 = 0x7C;
const VK_DOWN: u16 = 0x7D;
const VK_UP: u16 = 0x7E;
const VK_V: u16 = 0x09;
const VK_Y: u16 = 0x10;
const VK_Z: u16 = 0x06;

/// 기본 터미널과 많이 쓰는 터미널 앱
const TERMINALS: [&str; 9] = [
    "com.apple.Terminal",
    "com.googlecode.iterm2",
    "com.mitchellh.ghostty",
    "dev.warp.Warp-Stable",
    "net.kovidgoyal.kitty",
    "org.alacritty",
    "com.github.wez.wezterm",
    "co.zeit.hyper",
    "org.tabby",
];

/// 번들 이름이 `id` 인 앱이 터미널인지
pub fn is_terminal(id: &str) -> bool {
    TERMINALS.iter().any(|t| t.eq_ignore_ascii_case(id))
}

pub fn is_modifier(vk: u16) -> bool {
    (VK_RCOMMAND..=VK_RCONTROL).contains(&vk) && vk != VK_CAPS
}

/// 수정 키 여러 개를 숫자 하나에 담을 때의 자리
pub fn bit(vk: u16) -> u16 {
    1 << (vk - VK_RCOMMAND)
}

/// 기기에서 누른 키를 맥에서 누를 키로 바꾼다
pub struct Keyboard {
    /// 단축키를 바꾸는 중인지
    windows: bool,
    /// Ctrl 을 누를 때 터미널이 맨 앞에 있었는지
    terminal: bool,
    /// 기기에서 누르고 있는 수정 키 ([`bit`])
    held: u16,
    /// 왼쪽 Ctrl 과 왼쪽 Alt 대신 지금 누르고 있는 키
    ctrl: u16,
    alt: u16,
    /// 단축키 때문에 Shift 를 대신 누르거나(true) 떼는(false) 중
    shift: Option<bool>,
    /// 누르고 있는 키 → 맥에서 대신 누른 키
    keys: HashMap<u16, u16>,
}

impl Default for Keyboard {
    fn default() -> Keyboard {
        Keyboard {
            windows: false,
            terminal: false,
            held: 0,
            ctrl: VK_CONTROL,
            alt: VK_OPTION,
            shift: None,
            keys: HashMap::new(),
        }
    }
}

impl Keyboard {
    /// 윈도우 단축키를 바꿀지. 달라졌으면 true.
    /// 같은 값으로 다시 부르면 아무 일도 없다 (핑마다 불리므로, 단축키를 누르고 있는 중일 수도 있다)
    pub fn set_windows(&mut self, on: bool) -> bool {
        if self.windows == on {
            return false;
        }
        self.windows = on;
        self.before_mouse();
        true
    }

    /// 수정 키를 누르거나 뗐다. `terminal` = 맨 앞에 있는 앱이 터미널인지 (Ctrl 을 누를 때만 알아본다)
    pub fn modifier(&mut self, vk: u16, down: bool, terminal: impl FnOnce() -> bool) {
        if down == (self.held & bit(vk) != 0) {
            return; // 누르고 있는 동안 되풀이된 입력
        }
        self.held ^= bit(vk);
        self.shift = None;
        match vk {
            VK_CONTROL if down => {
                self.terminal = self.windows && terminal();
                self.ctrl = self.plain_ctrl();
            }
            VK_OPTION => self.alt = VK_OPTION,
            _ => {}
        }
    }

    /// 다른 키 없이 Ctrl 만 누르고 있을 때의 키
    fn plain_ctrl(&self) -> u16 {
        if self.windows && !self.terminal {
            VK_COMMAND
        } else {
            VK_CONTROL
        }
    }

    /// 키를 눌렀다 → (맥에서 누를 키, 누르고 있어서 되풀이된 입력인지)
    pub fn press(&mut self, vk: u16) -> (u16, bool) {
        if let Some(&key) = self.keys.get(&vk) {
            return (key, true);
        }
        let key = if self.windows { self.translate(vk) } else { vk };
        self.keys.insert(vk, key);
        (key, false)
    }

    /// 키를 뗐다 → 맥에서 뗄 키 (누른 적이 없으면 None)
    pub fn release(&mut self, vk: u16) -> Option<u16> {
        self.keys.remove(&vk)
    }

    /// 모두 뗀다 → 맥에서 뗄 키
    pub fn release_all(&mut self) -> Vec<u16> {
        (self.held, self.shift) = (0, None);
        self.keys.drain().map(|(_, key)| key).collect()
    }

    /// 마우스를 쓰기 전: 앞의 단축키 때문에 바꿔 누르고 있는 키를 되돌린다 (Ctrl+← 다음의 Ctrl+클릭)
    pub fn before_mouse(&mut self) {
        (self.ctrl, self.shift) = (self.plain_ctrl(), None);
    }

    /// 지금 맥에서 눌려 있어야 하는 수정 키 ([`bit`])
    pub fn modifiers(&self) -> u16 {
        let mut m = self.held & !(bit(VK_CONTROL) | bit(VK_OPTION));
        for (from, to) in [(VK_CONTROL, self.ctrl), (VK_OPTION, self.alt)] {
            if self.held & bit(from) != 0 {
                m |= bit(to);
            }
        }
        match self.shift {
            Some(true) => m | bit(VK_SHIFT),
            Some(false) => m & !(bit(VK_SHIFT) | bit(VK_RSHIFT)),
            None => m,
        }
    }

    /// 함께 누를 수정 키를 정하고, 맥에서 누를 키를 돌려준다.
    /// 정한 수정 키는 다음 키를 누르거나 Ctrl·Alt 를 뗄 때까지 그대로 둔다 (Alt+Tab 으로 앱을 고르는 동안)
    fn translate(&mut self, vk: u16) -> u16 {
        let held = |left: u16, right: u16| self.held & (bit(left) | bit(right)) != 0;
        let (shift, alt, win) =
            (held(VK_SHIFT, VK_RSHIFT), held(VK_OPTION, VK_ROPTION), held(VK_COMMAND, VK_RCOMMAND));
        let ctrl = self.held & bit(VK_CONTROL) != 0;
        self.alt = if vk == VK_TAB && !ctrl { VK_COMMAND } else { VK_OPTION };
        self.shift = None;
        if !ctrl {
            return vk;
        }
        let (instead, key) = match vk {
            _ if win => (VK_CONTROL, vk),
            VK_V if self.terminal => (VK_COMMAND, vk),
            _ if self.terminal && shift && !alt && is_character(vk) => (VK_COMMAND, vk),
            _ if self.terminal => (VK_CONTROL, vk),
            VK_LEFT | VK_RIGHT | VK_BACKSPACE | VK_DELETE if !alt => (VK_OPTION, vk),
            VK_HOME => (VK_COMMAND, VK_UP),
            VK_END => (VK_COMMAND, VK_DOWN),
            VK_Y if !shift && !alt => (VK_COMMAND, VK_Z),
            // 맥에서도 control 과 함께 쓰는 키. ⌘ 로 바꾸면 엉뚱한 기능이 켜진다 (⌘Tab 앱 전환, ⌘F5 VoiceOver)
            VK_TAB | VK_SPACE | VK_GRAVE | VK_ESCAPE | VK_PAGE_UP | VK_PAGE_DOWN => (VK_CONTROL, vk),
            _ if is_function_key(vk) => (VK_CONTROL, vk),
            _ => (VK_COMMAND, vk),
        };
        self.ctrl = instead;
        if key == VK_Z && vk == VK_Y {
            self.shift = Some(true); // 다시 하기는 ⌘⇧Z
        } else if self.terminal && instead == VK_COMMAND {
            self.shift = Some(false); // 맥의 터미널에서는 Shift 없이 ⌘C, ⌘V, ⌘T …
        }
        key
    }
}

/// 글자, 숫자, 기호 키
fn is_character(vk: u16) -> bool {
    vk <= 0x32 && !matches!(vk, VK_RETURN | VK_TAB | VK_SPACE)
}

/// F1 ~ F20
fn is_function_key(vk: u16) -> bool {
    matches!(vk, 0x60..=0x65 | 0x67 | 0x69 | 0x6A | 0x6B | 0x6D | 0x6F | 0x71 | 0x76 | 0x78 | 0x7A | 0x40 | 0x4F | 0x50 | 0x5A)
}

#[cfg(test)]
mod tests {
    use super::*;

    const C: u16 = 0x08;
    const F5: u16 = 0x60;

    fn from_windows() -> Keyboard {
        let mut k = Keyboard::default();
        assert!(k.set_windows(true));
        k
    }

    fn windows(terminal: bool) -> impl Fn(&[u16], u16) -> (Vec<u16>, u16) {
        move |mods, key| {
            let mut k = from_windows();
            for &m in mods {
                k.modifier(m, true, || terminal);
            }
            let (key, repeat) = k.press(key);
            assert!(!repeat);
            (pressed(&k), key)
        }
    }

    /// 맥에서 눌려 있는 수정 키
    fn pressed(k: &Keyboard) -> Vec<u16> {
        (VK_RCOMMAND..=VK_RCONTROL).filter(|&vk| is_modifier(vk) && k.modifiers() & bit(vk) != 0).collect()
    }

    #[test]
    fn ctrl_becomes_command() {
        let press = windows(false);
        assert_eq!(press(&[VK_CONTROL], C), (vec![VK_COMMAND], C));
        assert_eq!(press(&[VK_CONTROL], VK_V), (vec![VK_COMMAND], VK_V));
        assert_eq!(press(&[VK_CONTROL], VK_RETURN), (vec![VK_COMMAND], VK_RETURN));
        assert_eq!(press(&[VK_CONTROL, VK_SHIFT], VK_Z), (vec![VK_COMMAND, VK_SHIFT], VK_Z));
        assert_eq!(press(&[VK_CONTROL, VK_OPTION], C), (vec![VK_COMMAND, VK_OPTION], C));
        // 맥의 키를 그대로 쓰고 싶을 때
        assert_eq!(press(&[VK_COMMAND], C), (vec![VK_COMMAND], C));
        assert_eq!(press(&[VK_RCONTROL], C), (vec![VK_RCONTROL], C));
        assert_eq!(press(&[VK_CONTROL, VK_COMMAND], C), (vec![VK_COMMAND, VK_CONTROL], C));
        // 혼자 누르는 키는 그대로
        assert_eq!(press(&[], C), (vec![], C));
        assert_eq!(press(&[VK_SHIFT], VK_HOME), (vec![VK_SHIFT], VK_HOME));
        assert_eq!(press(&[VK_OPTION], C), (vec![VK_OPTION], C));
    }

    #[test]
    fn shortcuts_that_differ_on_the_mac() {
        let press = windows(false);
        assert_eq!(press(&[VK_CONTROL], VK_LEFT), (vec![VK_OPTION], VK_LEFT)); // 단어 단위
        assert_eq!(press(&[VK_CONTROL, VK_SHIFT], VK_RIGHT), (vec![VK_SHIFT, VK_OPTION], VK_RIGHT));
        assert_eq!(press(&[VK_CONTROL], VK_BACKSPACE), (vec![VK_OPTION], VK_BACKSPACE));
        assert_eq!(press(&[VK_CONTROL], VK_HOME), (vec![VK_COMMAND], VK_UP)); // 글의 처음
        assert_eq!(press(&[VK_CONTROL, VK_SHIFT], VK_END), (vec![VK_COMMAND, VK_SHIFT], VK_DOWN));
        assert_eq!(press(&[VK_CONTROL], VK_Y), (vec![VK_COMMAND, VK_SHIFT], VK_Z)); // 다시 하기
        assert_eq!(press(&[VK_CONTROL], VK_TAB), (vec![VK_CONTROL], VK_TAB)); // 다음 탭
        assert_eq!(press(&[VK_CONTROL], F5), (vec![VK_CONTROL], F5));
        assert_eq!(press(&[VK_OPTION], VK_TAB), (vec![VK_COMMAND], VK_TAB)); // 앱 전환
        assert_eq!(press(&[VK_OPTION, VK_SHIFT], VK_TAB), (vec![VK_COMMAND, VK_SHIFT], VK_TAB));
    }

    #[test]
    fn terminals_keep_control() {
        let press = windows(true);
        assert_eq!(press(&[VK_CONTROL], C), (vec![VK_CONTROL], C)); // 멈추기
        assert_eq!(press(&[VK_CONTROL], VK_LEFT), (vec![VK_CONTROL], VK_LEFT));
        assert_eq!(press(&[VK_CONTROL], VK_V), (vec![VK_COMMAND], VK_V));
        assert_eq!(press(&[VK_CONTROL, VK_SHIFT], VK_V), (vec![VK_COMMAND], VK_V));
        assert_eq!(press(&[VK_CONTROL, VK_SHIFT], C), (vec![VK_COMMAND], C));
        assert_eq!(press(&[VK_CONTROL, VK_SHIFT], VK_TAB), (vec![VK_SHIFT, VK_CONTROL], VK_TAB));
        assert!(is_terminal("com.apple.Terminal") && is_terminal("com.apple.terminal"));
        assert!(!is_terminal("com.apple.TextEdit"));
    }

    #[test]
    fn nothing_changes_from_a_mac() {
        let mut k = Keyboard::default();
        assert!(!k.set_windows(false));
        k.modifier(VK_CONTROL, true, || panic!("알아볼 필요가 없음"));
        assert_eq!((pressed(&k), k.press(VK_LEFT)), (vec![VK_CONTROL], (VK_LEFT, false)));
        assert_eq!((pressed(&k), k.press(VK_Y)), (vec![VK_CONTROL], (VK_Y, false)));
        k.modifier(VK_CONTROL, false, || false);
        k.modifier(VK_OPTION, true, || false);
        k.press(VK_TAB);
        assert_eq!(pressed(&k), [VK_OPTION]);
    }

    #[test]
    fn several_shortcuts_while_holding_ctrl() {
        let mut k = from_windows();
        k.modifier(VK_CONTROL, true, || false);
        assert_eq!(pressed(&k), [VK_COMMAND]);
        k.press(VK_LEFT);
        assert_eq!(pressed(&k), [VK_OPTION]);
        assert_eq!(k.release(VK_LEFT), Some(VK_LEFT));
        // 누르고 있는 Ctrl 이 되풀이되거나 그사이에 핑이 와도 바꿔 누른 키는 그대로
        k.modifier(VK_CONTROL, true, || true);
        assert!(!k.set_windows(true));
        assert_eq!(pressed(&k), [VK_OPTION]);
        k.press(C);
        assert_eq!(pressed(&k), [VK_COMMAND]);
        k.press(VK_Y);
        assert_eq!(pressed(&k), [VK_COMMAND, VK_SHIFT]);
        k.before_mouse();
        assert_eq!(pressed(&k), [VK_COMMAND]);
        k.modifier(VK_CONTROL, false, || false);
        assert!(pressed(&k).is_empty());
    }

    #[test]
    fn choosing_an_app_with_alt_tab() {
        let mut k = from_windows();
        k.modifier(VK_OPTION, true, || false);
        assert_eq!(pressed(&k), [VK_OPTION]);
        k.press(VK_TAB);
        k.release(VK_TAB);
        assert_eq!(pressed(&k), [VK_COMMAND]); // 고르는 동안 계속 눌려 있어야 한다
        k.modifier(VK_SHIFT, true, || false);
        k.press(VK_TAB);
        assert_eq!(pressed(&k), [VK_COMMAND, VK_SHIFT]);
        k.modifier(VK_OPTION, false, || false);
        assert_eq!(pressed(&k), [VK_SHIFT]);
        k.modifier(VK_OPTION, true, || false);
        assert_eq!(pressed(&k), [VK_SHIFT, VK_OPTION]);
    }

    #[test]
    fn the_same_key_is_released() {
        let mut k = from_windows();
        k.modifier(VK_CONTROL, true, || false);
        assert_eq!(k.press(VK_HOME), (VK_UP, false));
        assert_eq!(k.press(VK_HOME), (VK_UP, true));
        k.modifier(VK_CONTROL, false, || false);
        assert_eq!(k.release(VK_HOME), Some(VK_UP));
        assert_eq!(k.release(VK_HOME), None);
        k.modifier(VK_SHIFT, true, || false);
        k.press(C);
        assert_eq!(k.release_all(), [C]);
        assert!(pressed(&k).is_empty());
    }
}
