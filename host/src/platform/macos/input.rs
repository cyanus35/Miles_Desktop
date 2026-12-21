//! CGEvent 기반 키보드/마우스 주입 (손쉬운 사용 권한 필요).
//!
//! - 클라이언트는 Windows 스캔코드(set 1)를 보낸다 → macOS 가상 키코드(kVK_*)로 바꾼다
//! - 수정 키는 자리 그대로: Ctrl → Control, Win → Command, Alt → Option
//!   (호스트 설정 `ctrl_as_command = true` 면 Ctrl ↔ Command 를 맞바꾼다: Windows 습관대로 Ctrl+C 복사)
//! - 눌린 수정 키 상태를 추적해 모든 이벤트에 플래그를 붙인다
//! - 버튼을 누른 채 움직이면 Dragged 이벤트, 연속 클릭은 click state(더블클릭) 를 맞춘다
//! - 한/영 → Control+Space (이전 입력 소스), 한자 → Option+Return

use std::collections::HashSet;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use objc2::msg_send;
use objc2::rc::autoreleasepool;
use objc2::runtime::{AnyClass, AnyObject};

use miles_common::proto::button;

use super::ffi::*;
use crate::types::{pointer_moved_away, Mapping};

/// Ctrl 과 Command 맞바꾸기 (호스트 설정 ctrl_as_command)
static CTRL_AS_COMMAND: AtomicBool = AtomicBool::new(false);

pub fn set_ctrl_as_command(on: bool) {
    CTRL_AS_COMMAND.store(on, Ordering::Relaxed);
}

// CGEventType
const FLAGS_CHANGED: u32 = 12;
const MOUSE_MOVED: u32 = 5;
const LEFT_DOWN: u32 = 1;
const LEFT_UP: u32 = 2;
const RIGHT_DOWN: u32 = 3;
const RIGHT_UP: u32 = 4;
const LEFT_DRAGGED: u32 = 6;
const RIGHT_DRAGGED: u32 = 7;
const OTHER_DOWN: u32 = 25;
const OTHER_UP: u32 = 26;
const OTHER_DRAGGED: u32 = 27;

const HID_EVENT_TAP: u32 = 0;
const HID_SYSTEM_STATE: i32 = 1;
const MOUSE_EVENT_CLICK_STATE: u32 = 1;
const MOUSE_EVENT_BUTTON_NUMBER: u32 = 3;
const KEYBOARD_EVENT_AUTOREPEAT: u32 = 8;
const SCROLL_UNIT_PIXEL: u32 = 0;

// CGEventFlags
const FLAG_CAPS: u64 = 0x0001_0000;
const FLAG_SHIFT: u64 = 0x0002_0000;
const FLAG_CONTROL: u64 = 0x0004_0000;
const FLAG_OPTION: u64 = 0x0008_0000;
const FLAG_COMMAND: u64 = 0x0010_0000;
const FLAG_NUMPAD: u64 = 0x0020_0000;
const FLAG_FN: u64 = 0x0080_0000;
const FLAG_NONCOALESCED: u64 = 0x0100;

// kVK 수정 키
const VK_COMMAND: u16 = 0x37;
const VK_SHIFT: u16 = 0x38;
const VK_CAPS: u16 = 0x39;
const VK_OPTION: u16 = 0x3A;
const VK_CONTROL: u16 = 0x3B;
const VK_RSHIFT: u16 = 0x3C;
const VK_ROPTION: u16 = 0x3D;
const VK_RCONTROL: u16 = 0x3E;
const VK_RCOMMAND: u16 = 0x36;
const VK_SPACE: u16 = 0x31;
const VK_RETURN: u16 = 0x24;

/// 수정 키 → (장치 독립 플래그, 왼/오른쪽 구분 플래그)
fn modifier_bits(vk: u16) -> Option<(u64, u64)> {
    Some(match vk {
        VK_SHIFT => (FLAG_SHIFT, 0x02),
        VK_RSHIFT => (FLAG_SHIFT, 0x04),
        VK_CONTROL => (FLAG_CONTROL, 0x01),
        VK_RCONTROL => (FLAG_CONTROL, 0x2000),
        VK_OPTION => (FLAG_OPTION, 0x20),
        VK_ROPTION => (FLAG_OPTION, 0x40),
        VK_COMMAND => (FLAG_COMMAND, 0x08),
        VK_RCOMMAND => (FLAG_COMMAND, 0x10),
        _ => return None,
    })
}

/// 미디어 키 (NX_KEYTYPE_*): 시스템 정의 이벤트로 보낸다
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Media {
    VolumeUp = 0,
    VolumeDown = 1,
    Mute = 7,
    Play = 16,
    Next = 17,
    Previous = 18,
}

enum Target {
    Key(u16),
    Media(Media),
}

/// Windows 스캔코드(set 1) + 확장 비트 → macOS 키
fn map_scancode(sc: u16, ext: bool) -> Option<Target> {
    let swap = CTRL_AS_COMMAND.load(Ordering::Relaxed);
    let k = |v: u16| Some(Target::Key(v));
    if ext {
        return match sc {
            0x1C => k(0x4C), // 숫자패드 Enter
            0x1D => k(if swap { VK_RCOMMAND } else { VK_RCONTROL }),
            0x35 => k(0x4B), // 숫자패드 /
            0x37 => k(0x69), // PrintScreen → F13
            0x38 => k(VK_ROPTION),
            0x47 => k(0x73), // Home
            0x48 => k(0x7E), // ↑
            0x49 => k(0x74), // PageUp
            0x4B => k(0x7B), // ←
            0x4D => k(0x7C), // →
            0x4F => k(0x77), // End
            0x50 => k(0x7D), // ↓
            0x51 => k(0x79), // PageDown
            0x52 => k(0x72), // Insert → Help
            0x53 => k(0x75), // Delete → 앞으로 지우기
            0x5B => k(if swap { VK_CONTROL } else { VK_COMMAND }),
            0x5C => k(if swap { VK_RCONTROL } else { VK_RCOMMAND }),
            0x5D => k(0x6E), // 메뉴 키
            0x20 => Some(Target::Media(Media::Mute)),
            0x2E => Some(Target::Media(Media::VolumeDown)),
            0x30 => Some(Target::Media(Media::VolumeUp)),
            0x22 => Some(Target::Media(Media::Play)),
            0x19 => Some(Target::Media(Media::Next)),
            0x10 => Some(Target::Media(Media::Previous)),
            _ => None,
        };
    }
    let v: u16 = match sc {
        0x01 => 0x35, // Esc
        0x02 => 0x12,
        0x03 => 0x13,
        0x04 => 0x14,
        0x05 => 0x15,
        0x06 => 0x17,
        0x07 => 0x16,
        0x08 => 0x1A,
        0x09 => 0x1C,
        0x0A => 0x19,
        0x0B => 0x1D,
        0x0C => 0x1B, // -
        0x0D => 0x18, // =
        0x0E => 0x33, // Backspace
        0x0F => 0x30, // Tab
        0x10 => 0x0C, // Q
        0x11 => 0x0D,
        0x12 => 0x0E,
        0x13 => 0x0F,
        0x14 => 0x11,
        0x15 => 0x10,
        0x16 => 0x20,
        0x17 => 0x22,
        0x18 => 0x1F,
        0x19 => 0x23, // P
        0x1A => 0x21, // [
        0x1B => 0x1E, // ]
        0x1C => VK_RETURN,
        0x1D => {
            if swap {
                VK_COMMAND
            } else {
                VK_CONTROL
            }
        }
        0x1E => 0x00, // A
        0x1F => 0x01,
        0x20 => 0x02,
        0x21 => 0x03,
        0x22 => 0x05,
        0x23 => 0x04,
        0x24 => 0x26,
        0x25 => 0x28,
        0x26 => 0x25, // L
        0x27 => 0x29, // ;
        0x28 => 0x27, // '
        0x29 => 0x32, // `
        0x2A => VK_SHIFT,
        0x2B => 0x2A, // \
        0x2C => 0x06, // Z
        0x2D => 0x07,
        0x2E => 0x08,
        0x2F => 0x09,
        0x30 => 0x0B,
        0x31 => 0x2D,
        0x32 => 0x2E, // M
        0x33 => 0x2B, // ,
        0x34 => 0x2F, // .
        0x35 => 0x2C, // /
        0x36 => VK_RSHIFT,
        0x37 => 0x43, // 숫자패드 *
        0x38 => VK_OPTION,
        0x39 => VK_SPACE,
        0x3A => VK_CAPS,
        0x3B => 0x7A, // F1
        0x3C => 0x78,
        0x3D => 0x63,
        0x3E => 0x76,
        0x3F => 0x60,
        0x40 => 0x61,
        0x41 => 0x62,
        0x42 => 0x64,
        0x43 => 0x65,
        0x44 => 0x6D, // F10
        0x45 => 0x47, // NumLock → Clear
        0x46 => 0x6B, // ScrollLock → F14
        0x47 => 0x59, // 숫자패드 7
        0x48 => 0x5B,
        0x49 => 0x5C,
        0x4A => 0x4E, // 숫자패드 -
        0x4B => 0x56,
        0x4C => 0x57,
        0x4D => 0x58,
        0x4E => 0x45, // 숫자패드 +
        0x4F => 0x53,
        0x50 => 0x54,
        0x51 => 0x55,
        0x52 => 0x52, // 숫자패드 0
        0x53 => 0x41, // 숫자패드 .
        0x56 => 0x0A, // ISO 102번째 키
        0x57 => 0x67, // F11
        0x58 => 0x6F, // F12
        0x59 => 0x51, // 숫자패드 =
        0x64 => 0x69, // F13
        0x65 => 0x6B,
        0x66 => 0x71,
        0x67 => 0x6A,
        0x68 => 0x40,
        0x69 => 0x4F,
        0x6A => 0x50,
        0x6B => 0x5A, // F20
        0x70 => 0x68, // JIS かな
        0x73 => 0x5E, // JIS _
        0x7B => 0x66, // 無変換 → 英数
        0x7D => 0x5D, // JIS ¥
        0x7E => 0x5F, // 숫자패드 ,
        _ => return None,
    };
    k(v)
}

/// 실제 키보드가 붙이는 보조 플래그 (화살표·숫자패드·기능 키)
fn extra_flags(vk: u16) -> u64 {
    match vk {
        0x7B..=0x7E => FLAG_NUMPAD | FLAG_FN,
        0x72..=0x79 | 0x60..=0x6F | 0x7A | 0x40 | 0x4F | 0x50 | 0x5A => FLAG_FN,
        0x41 | 0x43 | 0x45 | 0x47 | 0x4B | 0x4C | 0x4E | 0x51..=0x5C | 0x5F => FLAG_NUMPAD,
        _ => 0,
    }
}

struct Source(CGEventSourceRef);
impl Drop for Source {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CFRelease(self.0 as CFTypeRef) };
        }
    }
}

pub struct Injector {
    source: Source,
    /// 눌린 키 (kVK)
    keys: HashSet<u16>,
    /// 눌린 수정 키의 플래그 (장치 독립 | 왼/오른쪽)
    mods: HashSet<u16>,
    caps: bool,
    media: HashSet<u8>,
    vks: HashSet<u16>,
    buttons: [bool; 5],
    pos: CGPoint,
    /// 기기가 포인터를 옮긴 적이 있음
    placed: bool,
    last_click: Option<(u8, Instant, CGPoint, i64)>,
    clicks: [i64; 5],
    wheel_rem: (i32, i32),
}

impl Default for Injector {
    fn default() -> Self {
        let source = unsafe { CGEventSourceCreate(HID_SYSTEM_STATE) };
        // 시작 위치: 현재 커서 위치
        let pos = cursor_location().unwrap_or_default();
        Injector {
            source: Source(source),
            keys: HashSet::new(),
            mods: HashSet::new(),
            caps: false,
            media: HashSet::new(),
            vks: HashSet::new(),
            buttons: [false; 5],
            pos,
            placed: false,
            last_click: None,
            clicks: [1; 5],
            wheel_rem: (0, 0),
        }
    }
}

/// 지금 포인터가 있는 자리
fn cursor_location() -> Option<CGPoint> {
    unsafe {
        let e = CGEventCreate(null_mut());
        if e.is_null() {
            return None;
        }
        let p = CGEventGetLocation(e);
        CFRelease(e as CFTypeRef);
        Some(p)
    }
}

fn post(e: CGEventRef) {
    if e.is_null() {
        return;
    }
    unsafe {
        CGEventPost(HID_EVENT_TAP, e);
        CFRelease(e as CFTypeRef);
    }
}

fn double_click_interval() -> Duration {
    let secs: f64 = AnyClass::get(c"NSEvent")
        .map(|c| unsafe { msg_send![c, doubleClickInterval] })
        .unwrap_or(0.5);
    Duration::from_secs_f64(secs.clamp(0.15, 2.0))
}

impl Injector {
    fn flags(&self) -> u64 {
        let mut f = FLAG_NONCOALESCED;
        for vk in &self.mods {
            if let Some((a, b)) = modifier_bits(*vk) {
                f |= a | b;
            }
        }
        if self.caps {
            f |= FLAG_CAPS;
        }
        f
    }

    fn post_key(&mut self, vk: u16, down: bool) {
        if modifier_bits(vk).is_some() {
            let changed = if down { self.mods.insert(vk) } else { self.mods.remove(&vk) };
            if !changed {
                return; // 누르고 있는 동안 되풀이된 입력
            }
            let e = unsafe { CGEventCreateKeyboardEvent(self.source.0, vk, down) };
            if !e.is_null() {
                unsafe {
                    CGEventSetType(e, FLAGS_CHANGED);
                    CGEventSetFlags(e, self.flags());
                }
            }
            post(e);
            return;
        }
        if vk == VK_CAPS {
            // 실제 Caps Lock 은 누를 때 상태가 바뀐다. 한국어 사용자는 보통 입력 소스 전환에 쓰인다
            if down {
                self.caps = !self.caps;
                let e = unsafe { CGEventCreateKeyboardEvent(self.source.0, vk, true) };
                if !e.is_null() {
                    unsafe {
                        CGEventSetType(e, FLAGS_CHANGED);
                        CGEventSetFlags(e, self.flags());
                    }
                }
                post(e);
            }
            return;
        }
        self.post_plain_key(vk, down, false);
    }

    /// 수정 키가 아닌 보통 키. `repeat` = 누르고 있어서 되풀이된 입력
    fn post_plain_key(&self, vk: u16, down: bool, repeat: bool) {
        let e = unsafe { CGEventCreateKeyboardEvent(self.source.0, vk, down) };
        if !e.is_null() {
            unsafe {
                CGEventSetFlags(e, self.flags() | extra_flags(vk));
                CGEventSetIntegerValueField(e, KEYBOARD_EVENT_AUTOREPEAT, repeat as i64);
            }
        }
        post(e);
    }

    fn tap(&mut self, modifier: u16, vk: u16) {
        let had = self.mods.contains(&modifier);
        if !had {
            self.post_key(modifier, true);
        }
        self.post_key(vk, true);
        self.post_key(vk, false);
        if !had {
            self.post_key(modifier, false);
        }
    }

    fn post_media(&mut self, m: Media, down: bool) {
        if down {
            self.media.insert(m as u8);
        } else if !self.media.remove(&(m as u8)) {
            return;
        }
        autoreleasepool(|_| unsafe {
            let Some(cls) = AnyClass::get(c"NSEvent") else { return };
            // NSEventTypeSystemDefined(14), subtype 8 (NX_SUBTYPE_AUX_CONTROL_BUTTONS)
            let data1: isize = ((m as isize) << 16) | if down { 0xA00 } else { 0xB00 };
            let flags: usize = if down { 0xA00 } else { 0xB00 };
            let ev: *mut AnyObject = msg_send![
                cls,
                otherEventWithType: 14usize,
                location: CGPoint::default(),
                modifierFlags: flags,
                timestamp: 0.0f64,
                windowNumber: 0isize,
                context: null_mut::<AnyObject>(),
                subtype: 8i16,
                data1: data1,
                data2: -1isize
            ];
            let Some(ev) = ev.as_ref() else { return };
            let cg: CGEventPtr = msg_send![ev, CGEvent];
            if !cg.0.is_null() {
                // CGEvent 프로퍼티는 NSEvent 소유 → 해제하지 않는다
                CGEventPost(HID_EVENT_TAP, cg.0);
            }
        });
    }

    pub fn key(&mut self, scancode: u16, extended: bool, down: bool) {
        match map_scancode(scancode, extended) {
            Some(Target::Key(vk)) => {
                if modifier_bits(vk).is_none() {
                    let changed = if down { self.keys.insert(vk) } else { self.keys.remove(&vk) };
                    if !changed {
                        // 누른 적 없는 키를 떼는 것은 무시하고, 계속 누르고 있는 키는 되풀이로 표시한다
                        // (Caps Lock 은 되풀이될 때마다 바뀌면 안 되므로 한 번만)
                        if down && vk != VK_CAPS {
                            self.post_plain_key(vk, true, true);
                        }
                        return;
                    }
                }
                self.post_key(vk, down);
            }
            Some(Target::Media(m)) => self.post_media(m, down),
            None => {}
        }
    }

    pub fn virtual_key(&mut self, vk: u16, down: bool) {
        if down {
            self.vks.insert(vk);
        } else {
            self.vks.remove(&vk);
        }
        match vk {
            // 한/영 → Control+Space (시스템 설정 → 키보드 → 단축키 → 입력 소스 의 '이전 입력 소스 선택')
            0x15 if down => self.tap(VK_CONTROL, VK_SPACE),
            // 한자 → Option+Return (macOS 한국어 입력기의 한자 변환)
            0x19 if down => self.tap(VK_OPTION, VK_RETURN),
            0xAD => self.post_media(Media::Mute, down),
            0xAE => self.post_media(Media::VolumeDown, down),
            0xAF => self.post_media(Media::VolumeUp, down),
            0xB0 => self.post_media(Media::Next, down),
            0xB1 => self.post_media(Media::Previous, down),
            0xB3 => self.post_media(Media::Play, down),
            _ => {}
        }
    }

    /// 원격 Caps Lock 상태 맞추기: macOS 에서는 하지 않는다
    /// (한국어 사용자는 Caps Lock 으로 입력 소스를 바꾸므로 임의로 누르면 한/영이 바뀐다)
    pub fn caps_lock(&mut self, _on: bool) {}

    pub fn mouse_move(&mut self, map: &Mapping, x: u16, y: u16) {
        let (px, py) = map.to_desktop(x, y);
        let Some(pts) = super::capture::points_of(map.monitor) else { return };
        let mw = map.monitor.width().max(1) as f64;
        let mh = map.monitor.height().max(1) as f64;
        let p = CGPoint {
            x: pts.origin.x + (px - map.monitor.left) as f64 * pts.size.width / mw,
            y: pts.origin.y + (py - map.monitor.top) as f64 * pts.size.height / mh,
        };
        if p == self.pos && !self.left_position() {
            return;
        }
        self.pos = p;
        self.placed = true;
        self.post_move();
    }

    /// 그 뒤로 다른 누군가(이 Mac 앞의 사람)가 포인터를 움직였는지
    fn left_position(&self) -> bool {
        let px = |p: CGPoint| (p.x.round() as i32, p.y.round() as i32);
        self.placed && cursor_location().is_some_and(|now| pointer_moved_away(px(self.pos), px(now)))
    }

    /// 포인터를 `pos` 로 옮긴다
    fn post_move(&self) {
        let (kind, btn) = if self.buttons[button::LEFT as usize] {
            (LEFT_DRAGGED, 0)
        } else if self.buttons[button::RIGHT as usize] {
            (RIGHT_DRAGGED, 1)
        } else if let Some(i) = (2..5).find(|&i| self.buttons[i]) {
            (OTHER_DRAGGED, i as u32)
        } else {
            (MOUSE_MOVED, 0)
        };
        let e = unsafe { CGEventCreateMouseEvent(self.source.0, kind, self.pos, btn) };
        if !e.is_null() {
            unsafe { CGEventSetFlags(e, self.flags()) };
        }
        post(e);
    }

    pub fn mouse_button(&mut self, b: u8, down: bool) {
        let (kind, btn) = match (b, down) {
            (button::LEFT, true) => (LEFT_DOWN, 0),
            (button::LEFT, false) => (LEFT_UP, 0),
            (button::RIGHT, true) => (RIGHT_DOWN, 1),
            (button::RIGHT, false) => (RIGHT_UP, 1),
            (button::MIDDLE, true) => (OTHER_DOWN, 2),
            (button::MIDDLE, false) => (OTHER_UP, 2),
            (button::BACK, true) => (OTHER_DOWN, 3),
            (button::BACK, false) => (OTHER_UP, 3),
            (button::FORWARD, true) => (OTHER_DOWN, 4),
            (button::FORWARD, false) => (OTHER_UP, 4),
            _ => return,
        };
        let i = b as usize;
        if !down && !self.buttons[i] {
            return;
        }
        self.buttons[i] = down;
        if down {
            // 같은 버튼을 가까운 위치에서 빠르게 다시 누르면 더블/트리플 클릭
            let now = Instant::now();
            let count = match self.last_click {
                Some((lb, t, p, n))
                    if lb == b
                        && now.duration_since(t) <= double_click_interval()
                        && (p.x - self.pos.x).abs() <= 4.0
                        && (p.y - self.pos.y).abs() <= 4.0 =>
                {
                    n + 1
                }
                _ => 1,
            };
            self.last_click = Some((b, now, self.pos, count));
            self.clicks[i] = count;
        }
        let e = unsafe { CGEventCreateMouseEvent(self.source.0, kind, self.pos, btn) };
        if !e.is_null() {
            unsafe {
                CGEventSetIntegerValueField(e, MOUSE_EVENT_CLICK_STATE, self.clicks[i]);
                CGEventSetIntegerValueField(e, MOUSE_EVENT_BUTTON_NUMBER, btn as i64);
                CGEventSetFlags(e, self.flags());
            }
        }
        post(e);
    }

    /// Windows 휠 단위(한 칸 = 120) → 픽셀 스크롤 (한 칸 ≈ 48pt)
    pub fn wheel(&mut self, dx: i32, dy: i32) {
        const PX_PER_NOTCH: i32 = 48;
        let ry = self.wheel_rem.1 + dy * PX_PER_NOTCH;
        let rx = self.wheel_rem.0 + dx * PX_PER_NOTCH;
        let (py, px) = (ry / 120, rx / 120);
        self.wheel_rem = (rx % 120, ry % 120);
        if px == 0 && py == 0 {
            return;
        }
        // 휠은 포인터가 있는 자리의 창으로 간다 (버튼 이벤트는 자리를 함께 싣는다)
        if self.left_position() {
            self.post_move();
        }
        // 세로: 둘 다 양수 = 위로. 가로: Windows 양수 = 오른쪽, macOS 양수 = 왼쪽
        let e = unsafe { CGEventCreateScrollWheelEvent2(self.source.0, SCROLL_UNIT_PIXEL, 2, py, -px, 0) };
        if !e.is_null() {
            unsafe { CGEventSetFlags(e, self.flags()) };
        }
        post(e);
    }

    /// 눌려 있는 모든 키와 버튼을 뗀다.
    pub fn release_all(&mut self) {
        for vk in std::mem::take(&mut self.keys) {
            self.post_key(vk, false);
        }
        for vk in self.mods.iter().copied().collect::<Vec<_>>() {
            self.post_key(vk, false);
        }
        for m in [Media::VolumeUp, Media::VolumeDown, Media::Mute, Media::Play, Media::Next, Media::Previous] {
            if self.media.contains(&(m as u8)) {
                self.post_media(m, false);
            }
        }
        self.vks.clear();
        for b in 0..5u8 {
            if self.buttons[b as usize] {
                self.mouse_button(b, false);
            }
        }
        self.wheel_rem = (0, 0);
    }
}
