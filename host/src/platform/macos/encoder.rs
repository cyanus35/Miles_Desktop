//! VideoToolbox 하드웨어 H.264 인코더.
//!
//! - Windows 클라이언트는 OpenH264 로 디코딩하므로 Baseline 프로필 (B 프레임 없음)
//! - 실시간 모드, 프레임 재정렬 없음, 키프레임은 요청이 있을 때만
//! - 캡처가 준 그림(CVPixelBuffer)을 그대로 받는다
//! - 출력은 AVCC(길이 접두) → Annex-B(start code) 로 바꾸고, 키프레임 앞에 SPS/PPS 를 붙인다
//! - encode() 는 결과가 나올 때까지 기다린다. 프레임마다 `VTCompressionSessionCompleteFrames` 로 재촉하면 모든 프레임을
//!   키프레임으로 만드는 인코더가 있으므로 콜백을 기다리고, 그래도 잘 안 되면 다른 방식을 쓴다 (ways.rs)

#![allow(non_upper_case_globals)]

use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::{Condvar, Mutex};
use std::time::Duration;

use miles_common::log;

use super::capture::Picture;
use super::ffi::*;
use crate::encoder::{EncodeError, EncodeSettings, RcMode};
use crate::ways::{Outcome, Picker, WAYS};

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
    fn VTSessionCopyProperty(
        session: CFTypeRef,
        key: CFStringRef,
        allocator: CFTypeRef,
        value_out: *mut c_void,
    ) -> OSStatus;
    fn VTCompressionSessionPrepareToEncodeFrames(session: CFTypeRef) -> OSStatus;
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
    static kVTCompressionPropertyKey_UsingHardwareAcceleratedVideoEncoder: CFStringRef;
    static kVTProfileLevel_H264_Baseline_AutoLevel: CFStringRef;
    static kVTEncodeFrameOptionKey_ForceKeyFrame: CFStringRef;
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFArrayCreate(alloc: CFTypeRef, values: *const CFTypeRef, count: isize, callbacks: *const c_void) -> CFTypeRef;
    static kCFTypeArrayCallBacks: c_void;
}

type OutputCallback = extern "C" fn(*mut c_void, *mut c_void, OSStatus, u32, *mut c_void);

/// 새 macOS 에만 있는 설정은 실행 중에 찾는다 (없으면 건너뜀)
fn vt_const(name: &std::ffi::CStr) -> CFStringRef {
    let h = load_framework(c"/System/Library/Frameworks/VideoToolbox.framework/VideoToolbox");
    framework_const(h, name)
}

const kCMVideoCodecType_H264: u32 = u32::from_be_bytes(*b"avc1");

/// 결과를 기다리는 시간. 첫 프레임은 인코더가 준비하는 시간까지 걸린다
const LIMIT: Duration = Duration::from_millis(200);
const FIRST_LIMIT: Duration = Duration::from_secs(2);

/// 이 Mac 의 인코더에 맞는 방식. 한 번 찾으면 다음 연결에서도 그대로 쓴다
static PICKER: Mutex<Picker> = Mutex::new(Picker::new());

/// 출력 콜백이 채우는 곳
#[derive(Default)]
struct Output {
    data: Vec<u8>,
    key: bool,
    error: Option<OSStatus>,
    got: bool,
}

#[derive(Default)]
struct Slot {
    output: Mutex<Output>,
    ready: Condvar,
}

/// 첫 프레임(또는 크기나 방식이 바뀐 프레임)에서 실제 인코더 세션을 만든다
pub struct H264 {
    settings: EncodeSettings,
    vt: Option<Vt>,
}

struct Vt {
    session: CFTypeRef,
    slot: Box<Slot>,
    size: (u32, u32),
    /// 인코더를 쓰는 방식 (WAYS 의 번호)
    way: usize,
    force_key_props: CFDictionaryRef,
    frames: u64,
}

// SAFETY: VTCompressionSession 은 한 스레드(영상 스레드)에서만 쓴다
unsafe impl Send for Vt {}

extern "C" fn on_output(refcon: *mut c_void, _frame: *mut c_void, status: OSStatus, _flags: u32, sbuf: *mut c_void) {
    // SAFETY: refcon 은 Vt 가 살아 있는 동안 유지되는 Box<Slot> 의 주소
    let slot = unsafe { &*(refcon as *const Slot) };
    let Ok(mut o) = slot.output.lock() else { return };
    if status != 0 {
        o.error = Some(status);
    } else if !sbuf.is_null() {
        unsafe { append_annexb(sbuf, &mut o) }; // sbuf 가 없으면 인코더가 버린 프레임
    }
    o.got = true;
    drop(o);
    slot.ready.notify_all();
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

/// 평균 비트레이트와, 1초 동안의 상한 (평균의 1.5배: 순간적인 큰 변화는 허용하되 회선이 막히지 않도록)
fn set_bitrate(session: CFTypeRef, s: &EncodeSettings) {
    let bps = (s.bitrate_kbps as i64 * 1000).min(i32::MAX as i64);
    unsafe {
        set_i32(session, kVTCompressionPropertyKey_AverageBitRate, bps as i32, "AverageBitRate");
        if s.rc != RcMode::Quality {
            let bytes = cf_i32((bps * 3 / 16) as i32);
            let secs = cf_f64(1.0);
            let vals = [bytes, secs];
            let arr = CFArrayCreate(null(), vals.as_ptr(), 2, &kCFTypeArrayCallBacks as *const c_void);
            set(session, kVTCompressionPropertyKey_DataRateLimits, arr, "DataRateLimits");
            for v in [bytes, secs, arr] {
                CFRelease(v);
            }
        }
    }
}

/// 어떤 인코더가 골라졌는지 (로그용)
fn kind(session: CFTypeRef) -> &'static str {
    let mut v: CFTypeRef = null();
    unsafe {
        let key = kVTCompressionPropertyKey_UsingHardwareAcceleratedVideoEncoder;
        if VTSessionCopyProperty(session, key, null(), (&mut v as *mut CFTypeRef).cast()) != 0 || v.is_null() {
            return "종류 모름";
        }
        let hardware = CFBooleanGetValue(v) != 0;
        CFRelease(v);
        if hardware {
            "하드웨어"
        } else {
            "소프트웨어"
        }
    }
}

impl H264 {
    pub fn new(s: &EncodeSettings) -> Result<Self, EncodeError> {
        Ok(H264 { settings: *s, vt: None })
    }

    /// 인코딩하는 도중에 비트레이트를 바꾼다
    pub fn set_bitrate(&mut self, kbps: u32) {
        if kbps == self.settings.bitrate_kbps {
            return;
        }
        self.settings.bitrate_kbps = kbps;
        if let Some(vt) = &self.vt {
            set_bitrate(vt.session, &self.settings);
        }
    }

    /// 프레임 하나 인코딩. `out` 에 Annex-B 데이터, 반환값은 키프레임 여부.
    pub fn encode(&mut self, picture: &Picture, force_key: bool, timestamp_ms: u64, out: &mut Vec<u8>) -> Result<bool, EncodeError> {
        let way = PICKER.lock().unwrap().way();
        let result = self.encode_in(way, picture, force_key, timestamp_ms, out);
        let outcome = result.as_ref().map_or(Outcome::Failed, |r| r.1);
        let mut picker = PICKER.lock().unwrap();
        if let Some(why) = picker.note(way, outcome) {
            log!("VideoToolbox: {why} → 인코더를 {}번 방식으로 써 봅니다", picker.way() + 1);
        }
        result.map(|r| r.0)
    }

    fn encode_in(
        &mut self,
        way: usize,
        picture: &Picture,
        force_key: bool,
        timestamp_ms: u64,
        out: &mut Vec<u8>,
    ) -> Result<(bool, Outcome), EncodeError> {
        if self.vt.as_ref().is_none_or(|v| v.size != picture.size() || v.way != way) {
            self.vt = None;
            self.vt = Some(Vt::create(&self.settings, picture.size(), way)?);
        }
        self.vt.as_mut().unwrap().encode(picture, force_key, timestamp_ms, out)
    }
}

impl Vt {
    fn create(s: &EncodeSettings, size: (u32, u32), number: usize) -> Result<Self, EncodeError> {
        let way = &WAYS[number];
        let slot: Box<Slot> = Box::default();
        let mut session: CFTypeRef = null();
        unsafe {
            // 이것은 인코더를 고를 때 정한다 (다른 설정은 만든 뒤에)
            let low_latency = match way.low_latency {
                true => vt_const(c"kVTVideoEncoderSpecification_EnableLowLatencyRateControl"),
                false => null(),
            };
            let spec = if low_latency.is_null() { null() } else { cf_dict(&[(low_latency, kCFBooleanTrue)]) };
            let st = VTCompressionSessionCreate(
                null(),
                size.0 as i32,
                size.1 as i32,
                kCMVideoCodecType_H264,
                spec,
                null(),
                null(),
                Some(on_output),
                &*slot as *const Slot as *mut c_void,
                &mut session,
            );
            if !spec.is_null() {
                CFRelease(spec);
            }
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
            set_bitrate(session, s);
            set_i32(session, kVTCompressionPropertyKey_ExpectedFrameRate, s.fps as i32, "ExpectedFrameRate");
            // 키프레임은 클라이언트가 요청할 때만 필요하다. 그래도 끝없이 큰 값은 피한다 (잘못 알아듣는 인코더가 있을 수 있음)
            set_i32(session, kVTCompressionPropertyKey_MaxKeyFrameInterval, 7200, "MaxKeyFrameInterval");
            let secs = cf_f64(240.0);
            set(session, kVTCompressionPropertyKey_MaxKeyFrameIntervalDuration, secs, "MaxKeyFrameIntervalDuration");
            CFRelease(secs);
            if way.no_delay {
                set_i32(session, kVTCompressionPropertyKey_MaxFrameDelayCount, 0, "MaxFrameDelayCount");
            }
            let st = VTCompressionSessionPrepareToEncodeFrames(session);
            if st != 0 {
                log!("VTCompressionSessionPrepareToEncodeFrames: OSStatus {st}");
            }
        }

        let key = unsafe { kVTEncodeFrameOptionKey_ForceKeyFrame };
        let force_key_props = cf_dict(&[(key, unsafe { kCFBooleanTrue })]);
        log!(
            "VideoToolbox H.264 인코더: {}x{}, {} kbps, {} fps, {}, {}번 방식",
            size.0,
            size.1,
            s.bitrate_kbps,
            s.fps,
            kind(session),
            number + 1
        );
        Ok(Vt { session, slot, size, way: number, force_key_props, frames: 0 })
    }

    /// 콜백이 결과를 넣을 때까지 기다린다. 시간 안에 왔으면 true
    fn wait(&self, limit: Duration) -> bool {
        let o = self.slot.output.lock().unwrap();
        self.slot.ready.wait_timeout_while(o, limit, |o| !o.got).unwrap().0.got
    }

    fn encode(
        &mut self,
        picture: &Picture,
        force_key: bool,
        timestamp_ms: u64,
        out: &mut Vec<u8>,
    ) -> Result<(bool, Outcome), EncodeError> {
        out.clear();
        *self.slot.output.lock().unwrap() = Output { data: std::mem::take(out), ..Output::default() };
        let first = self.frames == 0;
        let force = force_key || first;
        let mut late = false;
        let mut st = unsafe {
            VTCompressionSessionEncodeFrame(
                self.session,
                picture.buffer(),
                CMTime::new(timestamp_ms as i64, 1000),
                CMTime::INVALID,
                if force { self.force_key_props } else { null() },
                null_mut(),
                null_mut(),
            )
        };
        if st == 0 {
            let complete = WAYS[self.way].complete;
            late = !complete && !self.wait(if first { FIRST_LIMIT } else { LIMIT });
            if complete || late {
                st = unsafe { VTCompressionSessionCompleteFrames(self.session, CMTime::INVALID) };
            }
        }
        let o = std::mem::take(&mut *self.slot.output.lock().unwrap());
        *out = o.data;
        if st != 0 {
            return Err(EncodeError(format!("VTCompressionSessionEncodeFrame 실패 (OSStatus {st})")));
        }
        if let Some(e) = o.error {
            return Err(EncodeError(format!("인코딩 오류 (OSStatus {e})")));
        }
        if !o.got {
            return Err(EncodeError("결과가 나오지 않습니다".into()));
        }
        let key = o.key && !out.is_empty();
        // 인코더가 건너뛴 프레임은 세지 않는다: 첫 프레임이면 다음 프레임을 키프레임으로 만들어야 한다
        if !out.is_empty() {
            self.frames += 1;
        }
        let outcome = if late {
            Outcome::Late
        } else if force || out.is_empty() {
            Outcome::Neutral
        } else if key {
            Outcome::ExtraKey
        } else {
            Outcome::Good
        };
        Ok((key, outcome))
    }
}

impl Drop for Vt {
    fn drop(&mut self) {
        unsafe {
            // 남은 콜백이 모두 끝난 뒤에 없앤다
            VTCompressionSessionCompleteFrames(self.session, CMTime::INVALID);
            VTCompressionSessionInvalidate(self.session);
            CFRelease(self.session);
            CFRelease(self.force_key_props);
        }
    }
}
