//! macOS 시스템 프레임워크 C 함수 선언과 작은 도우미 (CoreFoundation, CoreGraphics, CoreVideo).
//!
//! 클라이언트(client/src/mac/vt.rs)와 같은 방식: 필요한 함수만 `extern "C"` 로 직접 선언하고
//! Objective-C 객체는 objc2 의 `msg_send!` 로 다룬다.

#![allow(non_upper_case_globals, non_snake_case, dead_code)]

use std::ffi::{c_char, c_void, CStr};
use std::ptr::null;

use objc2::encode::{Encode, Encoding, RefEncode};

pub type OSStatus = i32;
pub type CFTypeRef = *const c_void;
pub type CFStringRef = *const c_void;
pub type CFDictionaryRef = *const c_void;
pub type CGEventRef = *mut c_void;
pub type CGEventSourceRef = *mut c_void;
pub type CVPixelBufferRef = *mut c_void;
pub type CGDirectDisplayID = u32;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CGPoint {
    pub x: f64,
    pub y: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CGSize {
    pub width: f64,
    pub height: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CGRect {
    pub origin: CGPoint,
    pub size: CGSize,
}

// SAFETY: 64비트 macOS 에서 CGFloat = double, 구조체 배치가 Objective-C 와 같다
unsafe impl Encode for CGPoint {
    const ENCODING: Encoding = Encoding::Struct("CGPoint", &[f64::ENCODING, f64::ENCODING]);
}
unsafe impl RefEncode for CGPoint {
    const ENCODING_REF: Encoding = Encoding::Pointer(&Self::ENCODING);
}
unsafe impl Encode for CGSize {
    const ENCODING: Encoding = Encoding::Struct("CGSize", &[f64::ENCODING, f64::ENCODING]);
}
unsafe impl RefEncode for CGSize {
    const ENCODING_REF: Encoding = Encoding::Pointer(&Self::ENCODING);
}
unsafe impl Encode for CGRect {
    const ENCODING: Encoding = Encoding::Struct("CGRect", &[CGPoint::ENCODING, CGSize::ENCODING]);
}
unsafe impl RefEncode for CGRect {
    const ENCODING_REF: Encoding = Encoding::Pointer(&Self::ENCODING);
}

/// CMTime (CoreMedia)
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct CMTime {
    pub value: i64,
    pub timescale: i32,
    pub flags: u32,
    pub epoch: i64,
}

// SAFETY: `{?=qiIq}` (CMTime 은 typedef 된 익명 구조체)
unsafe impl Encode for CMTime {
    const ENCODING: Encoding =
        Encoding::Struct("?", &[i64::ENCODING, i32::ENCODING, u32::ENCODING, i64::ENCODING]);
}

impl CMTime {
    pub const fn new(value: i64, timescale: i32) -> CMTime {
        CMTime { value, timescale, flags: 1, epoch: 0 } // kCMTimeFlags_Valid
    }
    pub const INVALID: CMTime = CMTime { value: 0, timescale: 0, flags: 0, epoch: 0 };
}

/// AudioStreamBasicDescription (CoreAudioTypes)
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct AudioStreamBasicDescription {
    pub sample_rate: f64,
    pub format_id: u32,
    pub format_flags: u32,
    pub bytes_per_packet: u32,
    pub frames_per_packet: u32,
    pub bytes_per_frame: u32,
    pub channels_per_frame: u32,
    pub bits_per_channel: u32,
    pub reserved: u32,
}

pub const kAudioFormatFlagIsFloat: u32 = 1;

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct AudioBuffer {
    pub channels: u32,
    pub bytes: u32,
    pub data: *mut c_void,
}

/// AudioBufferList: 원래 길이가 정해지지 않은 구조체라 버퍼 8개까지 받을 자리를 잡아 둔다
#[repr(C)]
#[derive(Debug)]
pub struct AudioBufferList {
    pub count: u32,
    pub buffers: [AudioBuffer; 8],
}

/// CMSampleBufferRef 를 Objective-C 메서드 인자로 받기 위한 타입 (`^{opaqueCMSampleBuffer=}`)
#[repr(transparent)]
#[derive(Clone, Copy)]
pub struct CMSampleBufferRef(pub *mut c_void);
unsafe impl Encode for CMSampleBufferRef {
    const ENCODING: Encoding = Encoding::Pointer(&Encoding::Struct("opaqueCMSampleBuffer", &[]));
}

/// CGImageRef 반환값 (`^{CGImage=}`)
#[repr(transparent)]
#[derive(Clone, Copy)]
pub struct CGImageRef(pub *const c_void);
unsafe impl Encode for CGImageRef {
    const ENCODING: Encoding = Encoding::Pointer(&Encoding::Struct("CGImage", &[]));
}

/// CGEventRef 반환값 (`^{__CGEvent=}`)
#[repr(transparent)]
#[derive(Clone, Copy)]
pub struct CGEventPtr(pub CGEventRef);
unsafe impl Encode for CGEventPtr {
    const ENCODING: Encoding = Encoding::Pointer(&Encoding::Struct("__CGEvent", &[]));
}

pub const kCFStringEncodingUTF8: u32 = 0x0800_0100;
pub const kCFNumberSInt32Type: isize = 3;
pub const kCFNumberSInt64Type: isize = 4;
pub const kCFNumberFloat64Type: isize = 6;

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    pub fn CFRelease(cf: CFTypeRef);
    pub fn CFRetain(cf: CFTypeRef) -> CFTypeRef;
    pub fn CFStringCreateWithCString(alloc: CFTypeRef, s: *const c_char, encoding: u32) -> CFStringRef;
    pub fn CFNumberCreate(alloc: CFTypeRef, the_type: isize, value_ptr: *const c_void) -> CFTypeRef;
    pub fn CFNumberGetValue(number: CFTypeRef, the_type: isize, value_ptr: *mut c_void) -> u8;
    pub fn CFDictionaryCreate(
        alloc: CFTypeRef,
        keys: *const CFTypeRef,
        values: *const CFTypeRef,
        count: isize,
        key_callbacks: *const c_void,
        value_callbacks: *const c_void,
    ) -> CFDictionaryRef;
    pub fn CFDictionaryGetValue(dict: CFDictionaryRef, key: CFTypeRef) -> CFTypeRef;
    pub fn CFArrayGetCount(array: CFTypeRef) -> isize;
    pub fn CFArrayGetValueAtIndex(array: CFTypeRef, idx: isize) -> CFTypeRef;
    pub fn CFBooleanGetValue(b: CFTypeRef) -> u8;
    pub static kCFBooleanTrue: CFTypeRef;
    pub static kCFBooleanFalse: CFTypeRef;
    pub static kCFTypeDictionaryKeyCallBacks: c_void;
    pub static kCFTypeDictionaryValueCallBacks: c_void;
}

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    pub fn CGGetActiveDisplayList(max: u32, displays: *mut CGDirectDisplayID, count: *mut u32) -> i32;
    pub fn CGMainDisplayID() -> CGDirectDisplayID;
    pub fn CGDisplayBounds(display: CGDirectDisplayID) -> CGRect;
    pub fn CGDisplayIsBuiltin(display: CGDirectDisplayID) -> u32;
    pub fn CGDisplayCopyDisplayMode(display: CGDirectDisplayID) -> CFTypeRef;
    pub fn CGDisplayModeGetPixelWidth(mode: CFTypeRef) -> usize;
    pub fn CGDisplayModeGetPixelHeight(mode: CFTypeRef) -> usize;
    pub fn CGDisplayModeRelease(mode: CFTypeRef);
    pub fn CGRectMakeWithDictionaryRepresentation(dict: CFDictionaryRef, rect: *mut CGRect) -> bool;

    pub fn CGPreflightScreenCaptureAccess() -> bool;
    pub fn CGRequestScreenCaptureAccess() -> bool;

    pub fn CGEventSourceCreate(state: i32) -> CGEventSourceRef;
    pub fn CGEventCreateKeyboardEvent(source: CGEventSourceRef, key: u16, down: bool) -> CGEventRef;
    pub fn CGEventCreateMouseEvent(source: CGEventSourceRef, kind: u32, pos: CGPoint, button: u32) -> CGEventRef;
    pub fn CGEventCreateScrollWheelEvent2(
        source: CGEventSourceRef,
        units: u32,
        wheel_count: u32,
        wheel1: i32,
        wheel2: i32,
        wheel3: i32,
    ) -> CGEventRef;
    pub fn CGEventCreate(source: CGEventSourceRef) -> CGEventRef;
    pub fn CGEventGetLocation(event: CGEventRef) -> CGPoint;
    pub fn CGEventSetType(event: CGEventRef, kind: u32);
    pub fn CGEventSetFlags(event: CGEventRef, flags: u64);
    pub fn CGEventSetIntegerValueField(event: CGEventRef, field: u32, value: i64);
    pub fn CGEventPost(tap: u32, event: CGEventRef);

    pub fn CGColorSpaceCreateDeviceRGB() -> CFTypeRef;
    pub fn CGColorSpaceRelease(cs: CFTypeRef);
    pub fn CGBitmapContextCreate(
        data: *mut c_void,
        width: usize,
        height: usize,
        bits_per_component: usize,
        bytes_per_row: usize,
        space: CFTypeRef,
        bitmap_info: u32,
    ) -> CFTypeRef;
    pub fn CGContextDrawImage(ctx: CFTypeRef, rect: CGRect, image: CFTypeRef);
    pub fn CGContextRelease(ctx: CFTypeRef);
    pub fn CGImageGetWidth(image: CFTypeRef) -> usize;
    pub fn CGImageGetHeight(image: CFTypeRef) -> usize;
}

#[link(name = "CoreVideo", kind = "framework")]
extern "C" {
    pub fn CVPixelBufferLockBaseAddress(pb: CVPixelBufferRef, flags: u64) -> i32;
    pub fn CVPixelBufferUnlockBaseAddress(pb: CVPixelBufferRef, flags: u64) -> i32;
    pub fn CVPixelBufferGetBaseAddress(pb: CVPixelBufferRef) -> *mut c_void;
    pub fn CVPixelBufferGetBytesPerRow(pb: CVPixelBufferRef) -> usize;
    pub fn CVPixelBufferGetWidth(pb: CVPixelBufferRef) -> usize;
    pub fn CVPixelBufferGetHeight(pb: CVPixelBufferRef) -> usize;
    pub fn CVPixelBufferGetPixelFormatType(pb: CVPixelBufferRef) -> u32;
    pub fn CVPixelBufferGetBaseAddressOfPlane(pb: CVPixelBufferRef, plane: usize) -> *mut c_void;
    pub fn CVPixelBufferGetBytesPerRowOfPlane(pb: CVPixelBufferRef, plane: usize) -> usize;
    pub fn CVPixelBufferGetHeightOfPlane(pb: CVPixelBufferRef, plane: usize) -> usize;
    pub fn CVPixelBufferPoolCreatePixelBuffer(alloc: CFTypeRef, pool: CFTypeRef, out: *mut CVPixelBufferRef) -> i32;
    pub fn CVPixelBufferCreate(
        alloc: CFTypeRef,
        width: usize,
        height: usize,
        format: u32,
        attrs: CFDictionaryRef,
        out: *mut CVPixelBufferRef,
    ) -> i32;
    pub fn CVPixelBufferRelease(pb: CVPixelBufferRef);
    pub static kCVPixelBufferPixelFormatTypeKey: CFStringRef;
    pub static kCVPixelBufferWidthKey: CFStringRef;
    pub static kCVPixelBufferHeightKey: CFStringRef;
    pub static kCVPixelBufferIOSurfacePropertiesKey: CFStringRef;
}

#[link(name = "CoreMedia", kind = "framework")]
extern "C" {
    pub fn CMSampleBufferGetImageBuffer(sbuf: *mut c_void) -> CVPixelBufferRef;
    pub fn CMSampleBufferGetSampleAttachmentsArray(sbuf: *mut c_void, create_if_necessary: u8) -> CFTypeRef;
    pub fn CMSampleBufferGetFormatDescription(sbuf: *mut c_void) -> CFTypeRef;
    pub fn CMSampleBufferGetDataBuffer(sbuf: *mut c_void) -> *mut c_void;
    pub fn CMSampleBufferGetNumSamples(sbuf: *mut c_void) -> isize;
    pub fn CMAudioFormatDescriptionGetStreamBasicDescription(desc: CFTypeRef) -> *const AudioStreamBasicDescription;
    pub fn CMSampleBufferGetAudioBufferListWithRetainedBlockBuffer(
        sbuf: *mut c_void,
        size_needed_out: *mut usize,
        list_out: *mut AudioBufferList,
        list_size: usize,
        structure_allocator: CFTypeRef,
        block_allocator: CFTypeRef,
        flags: u32,
        block_buffer_out: *mut *mut c_void,
    ) -> OSStatus;
    pub fn CMSampleBufferIsValid(sbuf: *mut c_void) -> u8;
    pub fn CMBlockBufferGetDataLength(bb: *mut c_void) -> usize;
    pub fn CMBlockBufferCopyDataBytes(bb: *mut c_void, offset: usize, len: usize, dest: *mut c_void) -> OSStatus;
    pub fn CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
        desc: CFTypeRef,
        index: usize,
        ptr_out: *mut *const u8,
        size_out: *mut usize,
        count_out: *mut usize,
        nal_header_len_out: *mut i32,
    ) -> OSStatus;
    pub static kCMSampleAttachmentKey_NotSync: CFStringRef;
}

extern "C" {
    // libSystem (항상 링크됨)
    pub fn dlopen(path: *const c_char, mode: i32) -> *mut c_void;
    pub fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    pub fn dispatch_queue_create(label: *const c_char, attr: *const c_void) -> *mut c_void;
    pub fn pthread_set_qos_class_self_np(qos: u32, relative_priority: i32) -> i32;
}

pub const RTLD_LAZY: i32 = 0x1;

/// UTF-8 CFString 을 만든다 (호출자가 CFRelease)
pub fn cfstr(s: &CStr) -> CFStringRef {
    unsafe { CFStringCreateWithCString(null(), s.as_ptr(), kCFStringEncodingUTF8) }
}

pub fn cf_i32(v: i32) -> CFTypeRef {
    unsafe { CFNumberCreate(null(), kCFNumberSInt32Type, (&v as *const i32).cast()) }
}

pub fn cf_f64(v: f64) -> CFTypeRef {
    unsafe { CFNumberCreate(null(), kCFNumberFloat64Type, (&v as *const f64).cast()) }
}

pub fn cf_number_i64(n: CFTypeRef) -> Option<i64> {
    if n.is_null() {
        return None;
    }
    let mut v: i64 = 0;
    let ok = unsafe { CFNumberGetValue(n, kCFNumberSInt64Type, (&mut v as *mut i64).cast()) };
    (ok != 0).then_some(v)
}

pub fn cf_number_f64(n: CFTypeRef) -> Option<f64> {
    if n.is_null() {
        return None;
    }
    let mut v: f64 = 0.0;
    let ok = unsafe { CFNumberGetValue(n, kCFNumberFloat64Type, (&mut v as *mut f64).cast()) };
    (ok != 0).then_some(v)
}

/// CFDictionary 생성 (키/값은 CFRetain 되므로 호출자는 자기 것을 따로 해제)
pub fn cf_dict(pairs: &[(CFTypeRef, CFTypeRef)]) -> CFDictionaryRef {
    let keys: Vec<CFTypeRef> = pairs.iter().map(|p| p.0).collect();
    let vals: Vec<CFTypeRef> = pairs.iter().map(|p| p.1).collect();
    unsafe {
        CFDictionaryCreate(
            null(),
            keys.as_ptr(),
            vals.as_ptr(),
            pairs.len() as isize,
            &kCFTypeDictionaryKeyCallBacks as *const c_void,
            &kCFTypeDictionaryValueCallBacks as *const c_void,
        )
    }
}

/// 프레임워크를 실행 중에 불러온다 (오래된 macOS 에서도 실행 파일 자체는 열리도록)
pub fn load_framework(path: &CStr) -> *mut c_void {
    unsafe { dlopen(path.as_ptr(), RTLD_LAZY) }
}

/// 불러온 프레임워크의 전역 상수 (예: `NSString *const SCStreamFrameInfoStatus`)
pub fn framework_const(handle: *mut c_void, name: &CStr) -> CFTypeRef {
    if handle.is_null() {
        return null();
    }
    unsafe {
        let p = dlsym(handle, name.as_ptr()) as *const CFTypeRef;
        if p.is_null() {
            null()
        } else {
            *p
        }
    }
}
