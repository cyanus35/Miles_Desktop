//! macOS 시스템 기능: 클립보드(NSPasteboard), Caps Lock 상태, App Nap 방지.

use objc2::rc::{autoreleasepool, Retained};
use objc2::runtime::{AnyClass, AnyObject, Bool};
use objc2::msg_send;
use objc2_foundation::NSString;

use miles_common::clip::{Clip, Clipboard};
use miles_common::proto::to_unix_newlines;

#[link(name = "AppKit", kind = "framework")]
extern "C" {
    static NSPasteboardTypeString: &'static NSString;
}

fn class(name: &std::ffi::CStr) -> Option<&'static AnyClass> {
    AnyClass::get(name)
}

fn general_pasteboard() -> Option<Retained<AnyObject>> {
    let cls = class(c"NSPasteboard")?;
    unsafe { msg_send![cls, generalPasteboard] }
}

/// 이 Mac 의 클립보드
pub struct Pasteboard;

impl Clipboard for Pasteboard {
    fn seq(&mut self) -> i64 {
        autoreleasepool(|_| match general_pasteboard() {
            Some(pb) => {
                let n: isize = unsafe { msg_send![&pb, changeCount] };
                n as i64
            }
            None => -1,
        })
    }

    fn read(&mut self) -> Clip {
        autoreleasepool(|_| {
            let Some(pb) = general_pasteboard() else { return Clip::Other };
            let s: Option<Retained<NSString>> = unsafe { msg_send![&pb, stringForType: NSPasteboardTypeString] };
            s.map_or(Clip::Other, |s| Clip::Text(to_unix_newlines(&s.to_string())))
        })
    }

    fn write(&mut self, text: &str) -> bool {
        autoreleasepool(|_| {
            let Some(pb) = general_pasteboard() else { return false };
            let ns = NSString::from_str(&to_unix_newlines(text));
            unsafe {
                let _: isize = msg_send![&pb, clearContents];
                let ok: Bool = msg_send![&pb, setString: &*ns, forType: NSPasteboardTypeString];
                ok.as_bool()
            }
        })
    }
}

/// 현재 Caps Lock 이 켜져 있는지 (NSEventModifierFlagCapsLock = 1 << 16).
pub fn caps_lock_on() -> bool {
    let Some(cls) = class(c"NSEvent") else { return false };
    let flags: usize = unsafe { msg_send![cls, modifierFlags] };
    flags & (1 << 16) != 0
}

/// App Nap / 타이머 지연으로 인한 반응성 저하를 막는다. 반환된 토큰을 살려두는 동안 유지.
pub fn begin_latency_critical_activity() -> Option<Retained<AnyObject>> {
    autoreleasepool(|_| {
        let cls = class(c"NSProcessInfo")?;
        let info: Option<Retained<AnyObject>> = unsafe { msg_send![cls, processInfo] };
        let info = info?;
        // NSActivityUserInitiatedAllowingIdleSystemSleep | NSActivityLatencyCritical
        let options: u64 = (0x00FF_FFFF & !(1u64 << 20)) | 0xFF_0000_0000;
        let reason = NSString::from_str("Miles Desktop 원격 세션");
        unsafe { msg_send![&info, beginActivityWithOptions: options, reason: &*reason] }
    })
}
