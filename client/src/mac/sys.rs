//! macOS 시스템 기능: 클립보드(NSPasteboard), Caps Lock 상태, App Nap 방지, 화면의 픽셀 수.

use std::ffi::c_void;
use std::ptr::null;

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

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFRelease(cf: *const c_void);
    fn CFArrayGetCount(array: *const c_void) -> isize;
    fn CFArrayGetValueAtIndex(array: *const c_void, idx: isize) -> *const c_void;
}

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGDisplayCopyAllDisplayModes(display: u32, options: *const c_void) -> *const c_void;
    fn CGDisplayModeGetPixelWidth(mode: *const c_void) -> usize;
    fn CGDisplayModeGetPixelHeight(mode: *const c_void) -> usize;
    fn CGDisplayModeGetIOFlags(mode: *const c_void) -> u32;
}

/// 모니터가 실제로 가진 픽셀 수 (모르면 None)
pub fn native_pixels(display: u32) -> Option<(u32, u32)> {
    const NATIVE: u32 = 0x0200_0000; // kDisplayModeNativeFlag
    unsafe {
        let list = CGDisplayCopyAllDisplayModes(display, null());
        if list.is_null() {
            return None;
        }
        let size = (0..CFArrayGetCount(list))
            .map(|i| CFArrayGetValueAtIndex(list, i))
            .filter(|&m| CGDisplayModeGetIOFlags(m) & NATIVE != 0)
            .map(|m| (CGDisplayModeGetPixelWidth(m) as u32, CGDisplayModeGetPixelHeight(m) as u32))
            .max();
        CFRelease(list);
        size
    }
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
