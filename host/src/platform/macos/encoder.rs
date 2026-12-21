//! VideoToolbox 하드웨어 H.264 인코더.
//!
//! - Windows 클라이언트는 OpenH264 로 디코딩하므로 Baseline 프로필 (B 프레임 없음)
//! - 실시간 모드, 프레임 재정렬 없음, 키프레임은 요청이 있을 때만
//! - 출력은 AVCC(길이 접두) → Annex-B(start code) 로 바꾸고, 키프레임 앞에 SPS/PPS 를 붙인다
//! - `VTCompressionSessionCompleteFrames` 로 기다려서 encode() 는 동기식으로 동작한다

#![allow(non_upper_case_globals)]

use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::Mutex;

use miles_common::log;

use super::ffi::*;
use crate::convert::I420;
use crate::encoder::{EncodeError, EncodeSettings, RcMode};

#[link(name = "VideoToolbox", kind = "framework")]
extern "C" {
    fn VTCompressionSessionCreate(
        allocator: CFTypeRef,
        width: i32,
        height: i32,
        codec_type: u32,
        encoder_specification: CFDictionaryRef,
        source_image_buffer_attributes: CFDictionaryRef,
        compressed_data_allocator: CFTypeRef,
        output_callback: Option<OutputCallback>,
        output_callback_ref_con: *mut c_void,
        session_out: *mut CFTypeRef,
    ) -> OSStatus;
    fn VTSessionSetProperty(session: CFTypeRef, key: CFStringRef, value: CFTypeRef) -> OSStatus;
    fn VTCompressionSessionPrepareToEncodeFrames(session: CFTypeRef) -> OSStatus;
    fn VTCompressionSessionGetPixelBufferPool(session: CFTypeRef) -> CFTypeRef;
    fn VTCompressionSessionEncodeFrame(
        session: CFTypeRef,
        image_buffer: CVPixelBufferRef,
        pts: CMTime,
        duration: CMTime,
        frame_properties: CFDictionaryRef,
        source_frame_ref_con: *mut c_void,
        info_flags_out: *mut u32,
    ) -> OSStatus;
    fn VTCompressionSessionCompleteFrames(session: CFTypeRef, complete_until: CMTime) -> OSStatus;
    fn VTCompressionSessionInvalidate(session: CFTypeRef);

    static kVTCompressionPropertyKey_RealTime: CFStringRef;
    static kVTCompressionPropertyKey_ProfileLevel: CFStringRef;
    static kVTCompressionPropertyKey_AllowFrameReordering: CFStringRef;
    static kVTCompressionPropertyKey_AverageBitRate: CFStringRef;
    static kVTCompressionPropertyKey_DataRateLimits: CFStringRef;
    static kVTCompressionPropertyKey_ExpectedFrameRate: CFStringRef;
    static kVTCompressionPropertyKey_MaxKeyFrameInterval: CFStringRef;
    static kVTCompressionPropertyKey_MaxKeyFrameIntervalDuration: CFStringRef;
    static kVTCompressionPropertyKey_MaxFrameDelayCount: CFStringRef;
    static kVTProfileLevel_H264_Baseline_AutoLevel: CFStringRef;
    static kVTEncodeFrameOptionKey_ForceKeyFrame: CFStringRef;
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFArrayCreate(alloc: CFTypeRef, values: *const CFTypeRef, count: isize, callbacks: *const c_void) -> CFTypeRef;
    static kCFTypeArrayCallBacks: c_void;
}

type OutputCallback = extern "C" fn(*mut c_void, *mut c_void, OSStatus, u32, *mut c_void);

/// macOS 13+ 에만 있는 QP 범위 키는 실행 중에 찾는다 (없으면 건너뜀)
fn vt_const(name: &std::ffi::CStr) -> CFStringRef {
    let h = load_framework(c"/System/Library/Frameworks/VideoToolbox.framework/VideoToolbox");
    framework_const(h, name)
}

const kCMVideoCodecType_H264: u32 = u32::from_be_bytes(*b"avc1");
/// kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange (NV12, 제한 범위 — convert.rs 의 BT.709 제한 범위와 일치)
const NV12: u32 = u32::from_be_bytes(*b"420v");

/// 출력 콜백이 채우는 곳
#[derive(Default)]
struct Output {
    data: Vec<u8>,
    key: bool,
    error: Option<OSStatus>,
    got: bool,
}

/// 첫 프레임(또는 크기가 바뀐 프레임)에서 실제 인코더 세션을 만든다
pub struct H264 {
    settings: EncodeSettings,
    vt: Option<Vt>,
}

struct Vt {
    session: CFTypeRef,
    out: Box<Mutex<Output>>,
    width: usize,
    height: usize,
    force_key_props: CFDictionaryRef,
    frames: u64,
}

// SAFETY: VTCompressionSession 은 한 스레드(영상 스레드)에서만 쓴다
unsafe impl Send for Vt {}

extern "C" fn on_output(refcon: *mut c_void, _frame: *mut c_void, status: OSStatus, _flags: u32, sbuf: *mut c_void) {
    // SAFETY: refcon 은 Vt 가 살아 있는 동안 유지되는 Box<Mutex<Output>> 의 주소
    let out = unsafe { &*(refcon as *const Mutex<Output>) };
    let mut o = match out.lock() {
        Ok(o) => o,
        Err(_) => return,
    };
    o.got = true;
    if status != 0 {
        o.error = Some(status);
        return;
    }
    if sbuf.is_null() {
        return; // 프레임이 버려짐
    }
    unsafe { append_annexb(sbuf, &mut o) };
}

/// AVCC 샘플 → Annex-B. 키프레임이면 SPS/PPS 를 앞에 붙인다.
unsafe fn append_annexb(sbuf: *mut c_void, o: &mut Output) {
    const START: [u8; 4] = [0, 0, 0, 1];
    let mut key = true;
    let atts = CMSampleBufferGetSampleAttachmentsArray(sbuf, 0);
    if !atts.is_null() && CFArrayGetCount(atts) > 0 {
        let d = CFArrayGetValueAtIndex(atts, 0);
        let not_sync = CFDictionaryGetValue(d, kCMSampleAttachmentKey_NotSync);
        if !not_sync.is_null() && CFBooleanGetValue(not_sync) != 0 {
            key = false;
        }
    }
    let desc = CMSampleBufferGetFormatDescription(sbuf);
    let mut nal_len = 4i32;
    if !desc.is_null() {
        let mut count = 0usize;
        let mut p: *const u8 = null();
        let mut sz = 0usize;
        if CMVideoFormatDescriptionGetH264ParameterSetAtIndex(desc, 0, &mut p, &mut sz, &mut count, &mut nal_len) == 0
            && key
        {
            for i in 0..count {
                if CMVideoFormatDescriptionGetH264ParameterSetAtIndex(desc, i, &mut p, &mut sz, null_mut(), null_mut())
                    == 0
                    && !p.is_null()
                {
                    o.data.extend_from_slice(&START);
                    o.data.extend_from_slice(std::slice::from_raw_parts(p, sz));
                }
            }
        }
    }
    let bb = CMSampleBufferGetDataBuffer(sbuf);
    if bb.is_null() {
        return;
    }
    let len = CMBlockBufferGetDataLength(bb);
    let mut avcc = vec![0u8; len];
    if CMBlockBufferCopyDataBytes(bb, 0, len, avcc.as_mut_ptr().cast()) != 0 {
        return;
    }
    let n = nal_len.clamp(1, 4) as usize;
    let mut i = 0;
    while i + n <= avcc.len() {
        let mut l = 0usize;
        for b in &avcc[i..i + n] {
            l = (l << 8) | *b as usize;
        }
        i += n;
        if l == 0 || i + l > avcc.len() {
            break;
        }
        o.data.extend_from_slice(&START);
        o.data.extend_from_slice(&avcc[i..i + l]);
        i += l;
    }
    o.key |= key;
}

fn set(session: CFTypeRef, key: CFStringRef, value: CFTypeRef, what: &str) -> bool {
    if key.is_null() || value.is_null() {
        return false;
    }
    let st = unsafe { VTSessionSetProperty(session, key, value) };
    if st != 0 {
        log!("VideoToolbox 설정 무시됨: {what} (OSStatus {st})");
    }
    st == 0
}

fn set_i32(session: CFTypeRef, key: CFStringRef, v: i32, what: &str) -> bool {
    let n = cf_i32(v);
    let ok = set(session, key, n, what);
    unsafe { CFRelease(n) };
    ok
}

impl H264 {
    pub fn new(s: &EncodeSettings) -> Result<Self, EncodeError> {
        Ok(H264 { settings: *s, vt: None })
    }

    /// 프레임 하나 인코딩. `out` 에 Annex-B 데이터, 반환값은 키프레임 여부.
    pub fn encode(&mut self, img: &I420, force_key: bool, timestamp_ms: u64, out: &mut Vec<u8>) -> Result<bool, EncodeError> {
        if self.vt.as_ref().is_none_or(|v| v.width != img.width || v.height != img.height) {
            self.vt = None;
            self.vt = Some(Vt::create(&self.settings, img.width, img.height)?);
        }
        self.vt.as_mut().unwrap().encode(img, force_key, timestamp_ms, out)
    }
}

impl Vt {
    fn create(s: &EncodeSettings, width: usize, height: usize) -> Result<Self, EncodeError> {
        let out: Box<Mutex<Output>> = Box::default();
        let mut session: CFTypeRef = null();
        unsafe {
            // 인코더가 직접 만든 픽셀 버퍼 풀(IOSurface)을 쓰도록 원본 형식을 알려준다
            let fmt = cf_i32(NV12 as i32);
            let w = cf_i32(width as i32);
            let h = cf_i32(height as i32);
            let io = cf_dict(&[]);
            let attrs = cf_dict(&[
                (kCVPixelBufferPixelFormatTypeKey, fmt),
                (kCVPixelBufferWidthKey, w),
                (kCVPixelBufferHeightKey, h),
                (kCVPixelBufferIOSurfacePropertiesKey, io),
            ]);
            for v in [fmt, w, h, io] {
                CFRelease(v);
            }
            let st = VTCompressionSessionCreate(
                null(),
                width as i32,
                height as i32,
                kCMVideoCodecType_H264,
                null(),
                attrs,
                null(),
                Some(on_output),
                &*out as *const Mutex<Output> as *mut c_void,
                &mut session,
            );
            CFRelease(attrs);
            if st != 0 || session.is_null() {
                return Err(EncodeError(format!("VTCompressionSessionCreate 실패 (OSStatus {st})")));
            }
        }

        unsafe {
            set(session, kVTCompressionPropertyKey_RealTime, kCFBooleanTrue, "RealTime");
            if !set(session, kVTCompressionPropertyKey_ProfileLevel, kVTProfileLevel_H264_Baseline_AutoLevel, "Baseline")
            {
                VTCompressionSessionInvalidate(session);
                CFRelease(session);
                return Err(EncodeError("H.264 Baseline 프로필을 설정할 수 없습니다".into()));
            }
            set(session, kVTCompressionPropertyKey_AllowFrameReordering, kCFBooleanFalse, "AllowFrameReordering");
            let bps = (s.bitrate_kbps as i64 * 1000).min(i32::MAX as i64) as i32;
            set_i32(session, kVTCompressionPropertyKey_AverageBitRate, bps, "AverageBitRate");
            if s.rc != RcMode::Quality {
                // 1초 동안 평균의 1.5배까지 (순간적인 큰 변화는 허용하되 회선이 막히지 않도록)
                let bytes = cf_i32((bps as i64 * 3 / 16).min(i32::MAX as i64) as i32);
                let secs = cf_f64(1.0);
                let vals = [bytes, secs];
                let arr = CFArrayCreate(null(), vals.as_ptr(), 2, &kCFTypeArrayCallBacks as *const c_void);
                set(session, kVTCompressionPropertyKey_DataRateLimits, arr, "DataRateLimits");
                for v in [bytes, secs, arr] {
                    CFRelease(v);
                }
            }
            set_i32(session, kVTCompressionPropertyKey_ExpectedFrameRate, s.fps as i32, "ExpectedFrameRate");
            // 키프레임은 클라이언트가 요청할 때만 (정지 화면 + 주기적 키프레임 = 쓸데없는 트래픽)
            set_i32(session, kVTCompressionPropertyKey_MaxKeyFrameInterval, i32::MAX / 2, "MaxKeyFrameInterval");
            let day = cf_f64(86_400.0);
            set(session, kVTCompressionPropertyKey_MaxKeyFrameIntervalDuration, day, "MaxKeyFrameIntervalDuration");
            CFRelease(day);
            set_i32(session, kVTCompressionPropertyKey_MaxFrameDelayCount, 0, "MaxFrameDelayCount");
            // QP 범위 (macOS 13 이상, 하드웨어에 따라 무시될 수 있음)
            let min_qp = vt_const(c"kVTCompressionPropertyKey_MinAllowedFrameQP");
            let max_qp = vt_const(c"kVTCompressionPropertyKey_MaxAllowedFrameQP");
            if !min_qp.is_null() && s.qp_min > 0 {
                set_i32(session, min_qp, s.qp_min as i32, "MinAllowedFrameQP");
            }
            if !max_qp.is_null() && s.qp_max > 0 {
                set_i32(session, max_qp, s.qp_max as i32, "MaxAllowedFrameQP");
            }
            let st = VTCompressionSessionPrepareToEncodeFrames(session);
            if st != 0 {
                log!("VTCompressionSessionPrepareToEncodeFrames: OSStatus {st}");
            }
        }

        let key = unsafe { kVTEncodeFrameOptionKey_ForceKeyFrame };
        let force_key_props = cf_dict(&[(key, unsafe { kCFBooleanTrue })]);
        log!("VideoToolbox H.264 인코더: {width}x{height}, {} kbps, {} fps, Baseline", s.bitrate_kbps, s.fps);
        Ok(Vt { session, out, width, height, force_key_props, frames: 0 })
    }

    fn pixel_buffer(&self) -> Result<CVPixelBufferRef, EncodeError> {
        let mut pb: CVPixelBufferRef = null_mut();
        unsafe {
            let pool = VTCompressionSessionGetPixelBufferPool(self.session);
            let st = if pool.is_null() {
                -1
            } else {
                CVPixelBufferPoolCreatePixelBuffer(null(), pool, &mut pb)
            };
            if st != 0 || pb.is_null() {
                let st = CVPixelBufferCreate(null(), self.width, self.height, NV12, null(), &mut pb);
                if st != 0 || pb.is_null() {
                    return Err(EncodeError(format!("픽셀 버퍼 생성 실패 ({st})")));
                }
            }
        }
        Ok(pb)
    }

    /// I420 → NV12 픽셀 버퍼
    fn fill(&self, pb: CVPixelBufferRef, img: &I420) -> Result<(), EncodeError> {
        unsafe {
            if CVPixelBufferLockBaseAddress(pb, 0) != 0 {
                return Err(EncodeError("픽셀 버퍼 잠금 실패".into()));
            }
            let w = img.width;
            let h = img.height;
            let y_base = CVPixelBufferGetBaseAddressOfPlane(pb, 0) as *mut u8;
            let y_pitch = CVPixelBufferGetBytesPerRowOfPlane(pb, 0);
            let uv_base = CVPixelBufferGetBaseAddressOfPlane(pb, 1) as *mut u8;
            let uv_pitch = CVPixelBufferGetBytesPerRowOfPlane(pb, 1);
            let rows_y = CVPixelBufferGetHeightOfPlane(pb, 0).min(h);
            let rows_uv = CVPixelBufferGetHeightOfPlane(pb, 1).min(h / 2);
            if y_base.is_null() || uv_base.is_null() || y_pitch < w || uv_pitch < w {
                CVPixelBufferUnlockBaseAddress(pb, 0);
                return Err(EncodeError("픽셀 버퍼 형식이 맞지 않습니다".into()));
            }
            for row in 0..rows_y {
                let dst = std::slice::from_raw_parts_mut(y_base.add(row * y_pitch), w);
                dst.copy_from_slice(&img.y[row * w..row * w + w]);
            }
            let cw = w / 2;
            for row in 0..rows_uv {
                let dst = std::slice::from_raw_parts_mut(uv_base.add(row * uv_pitch), w);
                let u = &img.u[row * cw..row * cw + cw];
                let v = &img.v[row * cw..row * cw + cw];
                for ((d, &u), &v) in dst.chunks_exact_mut(2).zip(u).zip(v) {
                    d[0] = u;
                    d[1] = v;
                }
            }
            CVPixelBufferUnlockBaseAddress(pb, 0);
        }
        Ok(())
    }

    fn encode(&mut self, img: &I420, force_key: bool, timestamp_ms: u64, out: &mut Vec<u8>) -> Result<bool, EncodeError> {
        out.clear();
        if img.width != self.width || img.height != self.height {
            return Err(EncodeError("프레임 크기가 바뀌었습니다".into()));
        }
        let pb = self.pixel_buffer()?;
        let filled = self.fill(pb, img);
        if let Err(e) = filled {
            unsafe { CVPixelBufferRelease(pb) };
            return Err(e);
        }
        *self.out.lock().unwrap() = Output { data: std::mem::take(out), ..Output::default() };
        let force = force_key || self.frames == 0;
        let st = unsafe {
            let st = VTCompressionSessionEncodeFrame(
                self.session,
                pb,
                CMTime::new(timestamp_ms as i64, 1000),
                CMTime::INVALID,
                if force { self.force_key_props } else { null() },
                null_mut(),
                null_mut(),
            );
            CVPixelBufferRelease(pb);
            if st == 0 {
                VTCompressionSessionCompleteFrames(self.session, CMTime::INVALID)
            } else {
                st
            }
        };
        let o = std::mem::take(&mut *self.out.lock().unwrap());
        *out = o.data;
        if st != 0 {
            return Err(EncodeError(format!("VTCompressionSessionEncodeFrame 실패 (OSStatus {st})")));
        }
        if let Some(e) = o.error {
            return Err(EncodeError(format!("인코딩 오류 (OSStatus {e})")));
        }
        // 인코더가 건너뛴 프레임은 세지 않는다: 첫 프레임이면 다음 프레임을 키프레임으로 만들어야 한다
        if !out.is_empty() {
            self.frames += 1;
        }
        Ok(o.key && !out.is_empty())
    }
}

impl Drop for Vt {
    fn drop(&mut self) {
        unsafe {
            VTCompressionSessionInvalidate(self.session);
            CFRelease(self.session);
            CFRelease(self.force_key_props);
        }
    }
}
