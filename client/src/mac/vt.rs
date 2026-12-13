//! VideoToolbox 하드웨어 디코딩 + 표시 (AVSampleBufferDisplayLayer).
//!
//! H.264 데이터를 그대로 시스템 레이어에 넣으면 인텔 Quick Sync 하드웨어가 디코딩하고
//! GPU 가 바로 화면에 그린다. CPU 는 NAL 단위 포장만 하므로 저사양 맥에서도 부담이 거의 없다.

use std::ffi::c_void;
use std::ptr::{null, null_mut};

use objc2::encode::{Encode, Encoding};
use objc2::msg_send;
use objc2::rc::{autoreleasepool, Retained};
use objc2::runtime::{AnyClass, AnyObject, Bool};
use objc2::sel;
use objc2_foundation::NSString;

use miles_common::log;

type OSStatus = i32;
type CFTypeRef = *const c_void;

#[repr(transparent)]
#[derive(Clone, Copy)]
struct CMSampleBufferRef(*mut c_void);
// SAFETY: Objective-C 메서드 시그니처의 `^{opaqueCMSampleBuffer=}` 와 동일
unsafe impl Encode for CMSampleBufferRef {
    const ENCODING: Encoding = Encoding::Pointer(&Encoding::Struct("opaqueCMSampleBuffer", &[]));
}

#[repr(transparent)]
#[derive(Clone, Copy)]
struct CGColorRef(*const c_void);
// SAFETY: `^{CGColor=}`
unsafe impl Encode for CGColorRef {
    const ENCODING: Encoding = Encoding::Pointer(&Encoding::Struct("CGColor", &[]));
}

#[link(name = "CoreMedia", kind = "framework")]
extern "C" {
    fn CMVideoFormatDescriptionCreateFromH264ParameterSets(
        allocator: CFTypeRef,
        parameter_set_count: usize,
        parameter_set_pointers: *const *const u8,
        parameter_set_sizes: *const usize,
        nal_unit_header_length: i32,
        format_description_out: *mut CFTypeRef,
    ) -> OSStatus;
    fn CMBlockBufferCreateWithMemoryBlock(
        structure_allocator: CFTypeRef,
        memory_block: *mut c_void,
        block_length: usize,
        block_allocator: CFTypeRef,
        custom_block_source: *const c_void,
        offset_to_data: usize,
        data_length: usize,
        flags: u32,
        block_buffer_out: *mut *mut c_void,
    ) -> OSStatus;
    fn CMBlockBufferReplaceDataBytes(
        source_bytes: *const c_void,
        destination_buffer: *mut c_void,
        offset_into_destination: usize,
        data_length: usize,
    ) -> OSStatus;
    fn CMSampleBufferCreateReady(
        allocator: CFTypeRef,
        data_buffer: *mut c_void,
        format_description: CFTypeRef,
        num_samples: isize,
        num_sample_timing_entries: isize,
        sample_timing_array: *const c_void,
        num_sample_size_entries: isize,
        sample_size_array: *const usize,
        sample_buffer_out: *mut *mut c_void,
    ) -> OSStatus;
    fn CMSampleBufferGetSampleAttachmentsArray(sbuf: *mut c_void, create_if_necessary: u8) -> CFTypeRef;
    static kCMSampleAttachmentKey_DisplayImmediately: CFTypeRef;
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFArrayGetCount(array: CFTypeRef) -> isize;
    fn CFArrayGetValueAtIndex(array: CFTypeRef, idx: isize) -> CFTypeRef;
    fn CFDictionarySetValue(dict: CFTypeRef, key: CFTypeRef, value: CFTypeRef);
    fn CFRelease(cf: CFTypeRef);
    static kCFBooleanTrue: CFTypeRef;
}

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGColorCreateGenericGray(gray: f64, alpha: f64) -> *const c_void;
    fn CGColorRelease(color: *const c_void);
}

#[link(name = "AVFoundation", kind = "framework")]
extern "C" {
    static AVLayerVideoGravityResizeAspect: &'static NSString;
}

#[link(name = "QuartzCore", kind = "framework")]
extern "C" {}

const STATUS_FAILED: isize = 2; // AVQueuedSampleBufferRenderingStatusFailed
const BLOCK_BUFFER_ASSURE_MEMORY_NOW: u32 = 1;

/// Annex-B 바이트열에서 NAL 단위들을 꺼낸다 (start code 제거).
pub fn split_nals(data: &[u8]) -> Vec<&[u8]> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 <= data.len() {
        if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
            starts.push((i, i + 3));
            i += 3;
        } else {
            i += 1;
        }
    }
    let mut nals = Vec::with_capacity(starts.len());
    for (k, &(_, begin)) in starts.iter().enumerate() {
        let mut end = if k + 1 < starts.len() { starts[k + 1].0 } else { data.len() };
        // 4바이트 start code 의 앞 0 과 trailing zero 제거
        while end > begin && data[end - 1] == 0 {
            end -= 1;
        }
        if end > begin {
            nals.push(&data[begin..end]);
        }
    }
    nals
}

pub struct VtRenderer {
    _layer: Retained<AnyObject>,
    /// enqueue 대상: macOS 14+ 는 layer.sampleBufferRenderer, 그 이전은 layer 자신
    target: Retained<AnyObject>,
    format: CFTypeRef,
    sps: Vec<u8>,
    pps: Vec<u8>,
    need_key: bool,
    avcc: Vec<u8>,
}

impl VtRenderer {
    /// `ns_view`: winit 창의 NSView 포인터
    pub fn new(ns_view: *mut c_void) -> Result<Self, String> {
        autoreleasepool(|_| unsafe {
            let view = (ns_view as *mut AnyObject).as_ref().ok_or("NSView 없음")?;
            let cls = AnyClass::get(c"AVSampleBufferDisplayLayer").ok_or("AVSampleBufferDisplayLayer 없음")?;
            let layer: Option<Retained<AnyObject>> = msg_send![cls, new];
            let layer = layer.ok_or("레이어 생성 실패")?;
            let _: () = msg_send![&layer, setVideoGravity: AVLayerVideoGravityResizeAspect];
            let black = CGColorCreateGenericGray(0.0, 1.0);
            let _: () = msg_send![&layer, setBackgroundColor: CGColorRef(black)];
            CGColorRelease(black);
            // 창 콘텐츠 뷰를 이 레이어가 그대로 채우도록 (layer-hosting view): 크기 조절 자동
            let _: () = msg_send![view, setLayer: &*layer];
            let _: () = msg_send![view, setWantsLayer: Bool::YES];

            let has_renderer: Bool = msg_send![&layer, respondsToSelector: sel!(sampleBufferRenderer)];
            let target = if has_renderer.as_bool() {
                let r: Option<Retained<AnyObject>> = msg_send![&layer, sampleBufferRenderer];
                r.unwrap_or_else(|| layer.clone())
            } else {
                layer.clone()
            };
            Ok(VtRenderer {
                _layer: layer,
                target,
                format: null(),
                sps: Vec::new(),
                pps: Vec::new(),
                need_key: true,
                avcc: Vec::with_capacity(1 << 20),
            })
        })
    }

    fn flush(&mut self) {
        unsafe {
            let _: () = msg_send![&self.target, flush];
        }
    }

    fn log_error(&self) {
        autoreleasepool(|_| unsafe {
            let err: Option<Retained<AnyObject>> = msg_send![&self.target, error];
            if let Some(err) = err {
                let desc: Option<Retained<NSString>> = msg_send![&err, localizedDescription];
                if let Some(d) = desc {
                    log!("디코더 오류: {d}");
                }
            }
        });
    }

    fn set_format(&mut self, sps: &[u8], pps: &[u8]) -> bool {
        let ptrs = [sps.as_ptr(), pps.as_ptr()];
        let sizes = [sps.len(), pps.len()];
        let mut desc: CFTypeRef = null();
        let st = unsafe {
            CMVideoFormatDescriptionCreateFromH264ParameterSets(null(), 2, ptrs.as_ptr(), sizes.as_ptr(), 4, &mut desc)
        };
        if st != 0 || desc.is_null() {
            log!("H.264 형식 정보 생성 실패 (OSStatus {st})");
            return false;
        }
        if !self.format.is_null() {
            unsafe { CFRelease(self.format) };
            // 해상도 변경 등: 이전 디코딩 상태 비우기
            self.flush();
        }
        self.format = desc;
        self.sps = sps.to_vec();
        self.pps = pps.to_vec();
        true
    }

    /// 프레임 하나를 디코더에 넣는다. `Err` 면 호스트에 키프레임을 요청해야 한다.
    pub fn submit(&mut self, data: &[u8], keyframe: bool) -> Result<(), ()> {
        let nals = split_nals(data);
        let mut sps: Option<&[u8]> = None;
        let mut pps: Option<&[u8]> = None;
        self.avcc.clear();
        for nal in &nals {
            match nal[0] & 0x1F {
                7 => sps = Some(nal),
                8 => pps = Some(nal),
                1 | 5 => {
                    self.avcc.extend_from_slice(&(nal.len() as u32).to_be_bytes());
                    self.avcc.extend_from_slice(nal);
                }
                _ => {}
            }
        }
        if let (Some(s), Some(p)) = (sps, pps) {
            if (self.format.is_null() || s != self.sps.as_slice() || p != self.pps.as_slice()) && !self.set_format(s, p) {
                return Err(());
            }
        }
        if self.format.is_null() || self.avcc.is_empty() {
            return Err(());
        }
        if self.need_key && !keyframe {
            return Err(());
        }

        unsafe {
            let status: isize = msg_send![&self.target, status];
            let needs_flush: bool = {
                let responds: Bool = msg_send![&self.target, respondsToSelector: sel!(requiresFlushToResumeDecoding)];
                if responds.as_bool() {
                    let b: Bool = msg_send![&self.target, requiresFlushToResumeDecoding];
                    b.as_bool()
                } else {
                    false
                }
            };
            if status == STATUS_FAILED || needs_flush {
                if status == STATUS_FAILED {
                    self.log_error();
                }
                self.flush();
                if !keyframe {
                    self.need_key = true;
                    return Err(());
                }
            }

            let len = self.avcc.len();
            let mut block: *mut c_void = null_mut();
            let st = CMBlockBufferCreateWithMemoryBlock(
                null(),
                null_mut(),
                len,
                null(),
                null(),
                0,
                len,
                BLOCK_BUFFER_ASSURE_MEMORY_NOW,
                &mut block,
            );
            if st != 0 || block.is_null() {
                return Err(());
            }
            if CMBlockBufferReplaceDataBytes(self.avcc.as_ptr().cast(), block, 0, len) != 0 {
                CFRelease(block);
                return Err(());
            }
            let mut sample: *mut c_void = null_mut();
            let sizes = [len];
            let st = CMSampleBufferCreateReady(null(), block, self.format, 1, 0, null(), 1, sizes.as_ptr(), &mut sample);
            CFRelease(block);
            if st != 0 || sample.is_null() {
                return Err(());
            }
            let attachments = CMSampleBufferGetSampleAttachmentsArray(sample, 1);
            if !attachments.is_null() && CFArrayGetCount(attachments) > 0 {
                let dict = CFArrayGetValueAtIndex(attachments, 0);
                CFDictionarySetValue(dict, kCMSampleAttachmentKey_DisplayImmediately, kCFBooleanTrue);
            }
            let _: () = msg_send![&self.target, enqueueSampleBuffer: CMSampleBufferRef(sample)];
            CFRelease(sample);
        }
        if keyframe {
            self.need_key = false;
        }
        Ok(())
    }
}

impl Drop for VtRenderer {
    fn drop(&mut self) {
        if !self.format.is_null() {
            unsafe { CFRelease(self.format) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::split_nals;

    #[test]
    fn splits_annexb() {
        let d = [0, 0, 0, 1, 0x67, 1, 2, 0, 0, 1, 0x68, 3, 0, 0, 0, 1, 0x65, 9, 9];
        let n = split_nals(&d);
        assert_eq!(n, vec![&[0x67, 1, 2][..], &[0x68, 3][..], &[0x65, 9, 9][..]]);
    }
}
