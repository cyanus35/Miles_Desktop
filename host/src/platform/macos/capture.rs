//! ScreenCaptureKit 기반 화면 캡처 (macOS 12.3 이상).
//!
//! - SCStream 이 화면이 바뀔 때만 BGRA 프레임을 보낸다 (정지 화면이면 거의 0 부하)
//! - 프레임 정보의 변경 영역(dirty rects, 픽셀 단위)을 누적해 바뀐 부분만 변환한다
//! - 받은 CVPixelBuffer 를 그대로 붙잡아 두고 읽으므로 복사가 없다
//! - 마우스 커서는 영상에 넣지 않고(showsCursor = NO) 현재 시스템 커서 모양을 따로 보낸다
//!
//! 화면 기록 권한(시스템 설정 → 개인정보 보호 및 보안 → 화면 및 시스템 오디오 녹음)이 필요하다.

use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use block2::RcBlock;
use objc2::rc::{autoreleasepool, Allocated, Retained};
use objc2::runtime::{AnyClass, AnyObject, AnyProtocol, Bool, NSObject, NSObjectProtocol};
use objc2::{define_class, msg_send, AnyThread, ClassType, DefinedClass};
use objc2_foundation::NSString;

use miles_common::log;

use super::ffi::*;
use crate::types::{CaptureError, CursorImage, Dirty, FrameEvent, IRect};

/// 이 모니터를 캡처한다 (`rect` 는 픽셀 단위로 늘린 전역 좌표: 입력 변환용)
#[derive(Clone)]
pub struct Monitor {
    pub rect: IRect,
    pub name: String,
    pub id: CGDirectDisplayID,
    /// 전역 좌표(포인트) — CGEvent 가 쓰는 좌표계
    pub points: CGRect,
}

impl Monitor {
    /// `display` 에서 이 모니터를 가리키는 이름
    pub fn key(&self) -> String {
        self.id.to_string()
    }
}

/// 화면을 이루는 픽셀 수
fn pixels(id: CGDirectDisplayID) -> Option<(usize, usize)> {
    unsafe {
        let mode = CGDisplayCopyDisplayMode(id);
        if mode.is_null() {
            return None;
        }
        let size = (CGDisplayModeGetPixelWidth(mode), CGDisplayModeGetPixelHeight(mode));
        CGDisplayModeRelease(mode);
        Some(size)
    }
}

/// enumerate_monitors 가 마지막으로 찾은 (픽셀 사각형, 포인트 사각형). 입력 주입이 좌표 변환에 쓴다.
static GEOMETRY: Mutex<Vec<(IRect, CGRect)>> = Mutex::new(Vec::new());

/// 캡처 픽셀 사각형 → 그 모니터의 전역 포인트 사각형
pub(super) fn points_of(rect: IRect) -> Option<CGRect> {
    GEOMETRY.lock().unwrap().iter().find(|(r, _)| *r == rect).map(|(_, p)| *p)
}

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGDisplayMirrorsDisplay(display: CGDirectDisplayID) -> CGDirectDisplayID;
}

/// 연결된 디스플레이 목록. 주 디스플레이가 먼저, 나머지는 왼쪽→오른쪽 순.
pub fn enumerate_monitors() -> Result<Vec<Monitor>, String> {
    let mut ids = [0u32; 16];
    let mut n = 0u32;
    let err = unsafe { CGGetActiveDisplayList(ids.len() as u32, ids.as_mut_ptr(), &mut n) };
    if err != 0 {
        return Err(format!("디스플레이 목록을 읽을 수 없습니다 (CGError {err})"));
    }
    let main = unsafe { CGMainDisplayID() };
    let mut list = Vec::new();
    for &id in &ids[..n as usize] {
        // 미러링 중인 보조 디스플레이는 같은 화면이므로 건너뛴다
        if unsafe { CGDisplayMirrorsDisplay(id) } != 0 {
            continue;
        }
        let b = unsafe { CGDisplayBounds(id) };
        let (pw, ph) = pixels(id).unwrap_or((b.size.width.round() as usize, b.size.height.round() as usize));
        if pw == 0 || ph == 0 || b.size.width <= 0.0 {
            continue;
        }
        let scale = pw as f64 / b.size.width;
        let left = (b.origin.x * scale).round() as i32;
        let top = (b.origin.y * scale).round() as i32;
        let builtin = unsafe { CGDisplayIsBuiltin(id) } != 0;
        let name = format!(
            "{} ({}x{} pt)",
            if builtin { "내장 디스플레이".to_string() } else { format!("디스플레이 {id}") },
            b.size.width as i64,
            b.size.height as i64
        );
        list.push(Monitor {
            rect: IRect { left, top, right: left + pw as i32, bottom: top + ph as i32 },
            name,
            id,
            points: b,
        });
    }
    list.sort_by(|a, b| {
        (a.id != main, a.points.origin.x as i64, a.points.origin.y as i64).cmp(&(
            b.id != main,
            b.points.origin.x as i64,
            b.points.origin.y as i64,
        ))
    });
    *GEOMETRY.lock().unwrap() = list.iter().map(|m| (m.rect, m.points)).collect();
    Ok(list)
}

pub fn virtual_desktop(monitors: &[Monitor]) -> IRect {
    crate::types::bounding(monitors.iter().map(|m| m.rect))
}

// ── ScreenCaptureKit 불러오기 ────────────────────────────

pub(super) struct Sck {
    status_key: CFTypeRef,
    dirty_key: CFTypeRef,
}
// SAFETY: 프레임워크 전역 상수(불변 NSString)의 주소일 뿐
unsafe impl Send for Sck {}
unsafe impl Sync for Sck {}

static SCK: OnceLock<Option<Sck>> = OnceLock::new();

pub(super) fn sck() -> Option<&'static Sck> {
    SCK.get_or_init(|| {
        let h = load_framework(c"/System/Library/Frameworks/ScreenCaptureKit.framework/ScreenCaptureKit");
        if h.is_null() || AnyClass::get(c"SCStream").is_none() {
            return None;
        }
        // 출력 객체가 SCStreamOutput / SCStreamDelegate 프로토콜을 따른다고 알린다
        let cls = StreamOutput::class() as *const AnyClass as *mut AnyClass;
        for name in [c"SCStreamOutput", c"SCStreamDelegate"] {
            if let Some(p) = AnyProtocol::get(name) {
                unsafe { objc2::ffi::class_addProtocol(cls, p) };
            }
        }
        Some(Sck {
            status_key: framework_const(h, c"SCStreamFrameInfoStatus"),
            dirty_key: framework_const(h, c"SCStreamFrameInfoDirtyRects"),
        })
    })
    .as_ref()
}

/// MILES_SCK_DIRTY=off 이면 변경 영역 정보를 쓰지 않고 매번 전체를 변환한다 (문제 확인용)
fn use_dirty_rects() -> bool {
    static V: OnceLock<bool> = OnceLock::new();
    *V.get_or_init(|| !matches!(std::env::var("MILES_SCK_DIRTY").as_deref(), Ok("off") | Ok("0")))
}

// ── 프레임 수신 객체 (SCStreamOutput) ─────────────────────

/// 붙잡아 둔 프레임 (CVPixelBuffer, CFRetain 된 상태)
struct PixelBuffer(CVPixelBufferRef);
// SAFETY: CVPixelBuffer 는 스레드 간에 넘겨도 된다 (읽을 때는 lock 으로 보호)
unsafe impl Send for PixelBuffer {}
impl Drop for PixelBuffer {
    fn drop(&mut self) {
        unsafe { CFRelease(self.0 as CFTypeRef) };
    }
}

#[derive(Default)]
struct State {
    latest: Option<PixelBuffer>,
    fresh: bool,
    dirty: Vec<IRect>,
    full: bool,
    stopped: Option<String>,
}

struct Shared {
    state: Mutex<State>,
    cv: Condvar,
    /// 출력 픽셀 / 포인트 비율. 변경 영역의 단위(포인트/출력 픽셀)가 문서화되어 있지 않아서
    /// 두 해석의 합집합을 변환한다 (어느 쪽이든 빠짐없이 갱신된다)
    pt_scale: f64,
}

impl Shared {
    fn on_sample(&self, sb: *mut c_void, kind: isize) {
        // 0 = SCStreamOutputTypeScreen
        if kind != 0 || sb.is_null() || unsafe { CMSampleBufferIsValid(sb) } == 0 {
            return;
        }
        let Some(k) = sck() else { return };
        let mut dirty: Option<Vec<IRect>> = None;
        unsafe {
            let atts = CMSampleBufferGetSampleAttachmentsArray(sb, 0);
            if !atts.is_null() && CFArrayGetCount(atts) > 0 {
                let info = CFArrayGetValueAtIndex(atts, 0);
                if !k.status_key.is_null() {
                    // SCFrameStatus: 0 Complete, 1 Idle, 2 Blank, 3 Suspended, 4 Started, 5 Stopped
                    match cf_number_i64(CFDictionaryGetValue(info, k.status_key)) {
                        Some(0) | None => {}
                        Some(5) => {
                            self.stop("화면 캡처가 멈췄습니다".into());
                            return;
                        }
                        Some(_) => return,
                    }
                }
                if use_dirty_rects() && !k.dirty_key.is_null() {
                    let arr = CFDictionaryGetValue(info, k.dirty_key);
                    if !arr.is_null() {
                        let n = CFArrayGetCount(arr);
                        let k = self.pt_scale;
                        let both = (k - 1.0).abs() > 0.01;
                        let mut v = Vec::with_capacity(n as usize * if both { 2 } else { 1 });
                        let to_irect = |r: &CGRect, s: f64| IRect {
                            left: (r.origin.x * s).floor() as i32,
                            top: (r.origin.y * s).floor() as i32,
                            right: ((r.origin.x + r.size.width) * s).ceil() as i32,
                            bottom: ((r.origin.y + r.size.height) * s).ceil() as i32,
                        };
                        for i in 0..n {
                            let mut r = CGRect::default();
                            if CGRectMakeWithDictionaryRepresentation(CFArrayGetValueAtIndex(arr, i), &mut r) {
                                v.push(to_irect(&r, 1.0));
                                if both {
                                    v.push(to_irect(&r, k));
                                }
                            }
                        }
                        dirty = Some(v);
                    }
                }
            }
        }
        let pb = unsafe { CMSampleBufferGetImageBuffer(sb) };
        if pb.is_null() {
            return;
        }
        unsafe { CFRetain(pb as CFTypeRef) };
        let mut st = self.state.lock().unwrap();
        st.latest = Some(PixelBuffer(pb));
        st.fresh = true;
        match dirty {
            Some(v) if !st.full => {
                st.dirty.extend(v);
                if st.dirty.len() > 192 {
                    st.full = true;
                    st.dirty.clear();
                }
            }
            Some(_) => {}
            None => {
                st.full = true;
                st.dirty.clear();
            }
        }
        drop(st);
        self.cv.notify_all();
    }

    fn stop(&self, why: String) {
        self.state.lock().unwrap().stopped = Some(why);
        self.cv.notify_all();
    }
}

struct OutputIvars {
    shared: Arc<Shared>,
}

define_class!(
    // SAFETY: NSObject 는 서브클래스 제약이 없고, StreamOutput 은 Drop 을 구현하지 않는다
    #[unsafe(super(NSObject))]
    #[name = "MilesDesktopStreamOutput"]
    #[ivars = OutputIvars]
    struct StreamOutput;

    impl StreamOutput {
        #[unsafe(method(stream:didOutputSampleBuffer:ofType:))]
        fn did_output(&self, _stream: *mut AnyObject, sample: CMSampleBufferRef, kind: isize) {
            self.ivars().shared.on_sample(sample.0, kind);
        }

        #[unsafe(method(stream:didStopWithError:))]
        fn did_stop(&self, _stream: *mut AnyObject, error: *mut AnyObject) {
            let why = describe_error(error).unwrap_or_else(|| "화면 캡처가 멈췄습니다".into());
            self.ivars().shared.stop(why);
        }
    }

    unsafe impl NSObjectProtocol for StreamOutput {}
);

impl StreamOutput {
    fn new(shared: Arc<Shared>) -> Retained<Self> {
        let this = Self::alloc().set_ivars(OutputIvars { shared });
        unsafe { msg_send![super(this), init] }
    }
}

/// NSError → (설명, 코드)
pub(super) fn describe_error(err: *mut AnyObject) -> Option<String> {
    let err = unsafe { err.as_ref() }?;
    autoreleasepool(|_| unsafe {
        let code: isize = msg_send![err, code];
        let desc: Option<Retained<NSString>> = msg_send![err, localizedDescription];
        let text = desc.map(|d| d.to_string()).unwrap_or_default();
        // SCStreamErrorUserDeclined (-3801): 화면 기록 권한 없음
        if code == -3801 {
            Some(PERMISSION_HINT.to_string())
        } else {
            Some(format!("{text} (코드 {code})"))
        }
    })
}

const PERMISSION_HINT: &str = "화면 기록 권한이 필요합니다 · Mac 의 시스템 설정 → 개인정보 보호 및 보안 → \
     화면 및 시스템 오디오 녹음 에서 Miles Desktop 을 켠 뒤 공유를 다시 시작하세요";

/// Objective-C 객체를 다른 스레드(완료 블록 → 대기 스레드)로 넘기기 위한 포장
pub(super) struct SendObj(pub(super) Retained<AnyObject>);
// SAFETY: SCShareableContent 는 불변 스냅샷이고, 받은 쪽 한 스레드에서만 쓴다
unsafe impl Send for SendObj {}

static LAST_DENIED: Mutex<Option<Instant>> = Mutex::new(None);
static REQUESTED: AtomicBool = AtomicBool::new(false);

/// 화면 기록 권한 확인. 없으면 (한 번만) 시스템 권한 창을 띄운다.
pub(super) fn screen_access(prompt: bool) -> bool {
    if unsafe { CGPreflightScreenCaptureAccess() } {
        return true;
    }
    if prompt && !REQUESTED.swap(true, Ordering::Relaxed) {
        return unsafe { CGRequestScreenCaptureAccess() };
    }
    false
}

pub(super) fn shareable_content() -> Result<SendObj, String> {
    let cls = AnyClass::get(c"SCShareableContent").ok_or("SCShareableContent 없음")?;
    let (tx, rx) = mpsc::channel::<Result<SendObj, String>>();
    let block = RcBlock::new(move |content: *mut AnyObject, error: *mut AnyObject| {
        let r = match unsafe { Retained::retain(content) } {
            Some(c) => Ok(SendObj(c)),
            None => Err(describe_error(error).unwrap_or_else(|| "화면 목록을 받을 수 없습니다".into())),
        };
        let _ = tx.send(r);
    });
    unsafe {
        let _: () = msg_send![
            cls,
            getShareableContentExcludingDesktopWindows: Bool::NO,
            onScreenWindowsOnly: Bool::YES,
            completionHandler: &*block
        ];
    }
    rx.recv_timeout(Duration::from_secs(5)).map_err(|_| "화면 목록 응답 없음 (5초)".to_string())?
}

/// 완료 블록 `^(NSError *)` 를 기다린다
pub(super) fn wait_error_block(
    call: impl FnOnce(&block2::Block<dyn Fn(*mut AnyObject)>),
    timeout: Duration,
) -> Result<(), String> {
    let (tx, rx) = mpsc::channel::<Option<String>>();
    let block = RcBlock::new(move |error: *mut AnyObject| {
        let _ = tx.send(describe_error(error));
    });
    call(&block);
    match rx.recv_timeout(timeout) {
        Ok(None) => Ok(()),
        Ok(Some(e)) => Err(e),
        Err(_) => Err("응답 없음".into()),
    }
}

// ── 커서 모양 ─────────────────────────────────────────

struct CursorWatcher {
    next: Instant,
    scale: f64,
    failed: u32,
}

impl CursorWatcher {
    /// 현재 시스템 커서(다른 앱의 I-빔, 손가락 등 포함)를 RGBA 로
    fn poll(&mut self) -> Option<CursorImage> {
        if Instant::now() < self.next {
            return None;
        }
        // 계속 읽지 못하면 가끔만 다시 해 본다
        self.next = Instant::now() + Duration::from_millis(if self.failed > 20 { 1000 } else { 60 });
        let img = autoreleasepool(|_| unsafe { current_cursor(self.scale) });
        if img.is_none() {
            self.failed += 1;
        } else {
            self.failed = 0;
        }
        img
    }
}

#[link(name = "AppKit", kind = "framework")]
extern "C" {}

unsafe fn current_cursor(scale: f64) -> Option<CursorImage> {
    let cls = AnyClass::get(c"NSCursor")?;
    let cursor: *mut AnyObject = msg_send![cls, currentSystemCursor];
    let cursor = cursor.as_ref()?;
    let image: *mut AnyObject = msg_send![cursor, image];
    let image = image.as_ref()?;
    let hot: CGPoint = msg_send![cursor, hotSpot];
    let size: CGSize = msg_send![image, size];
    if size.width <= 0.0 || size.height <= 0.0 {
        return None;
    }
    let cg: CGImageRef = msg_send![
        image,
        CGImageForProposedRect: null_mut::<CGRect>(),
        context: null_mut::<AnyObject>(),
        hints: null_mut::<AnyObject>()
    ];
    if cg.0.is_null() {
        return None;
    }
    let w = ((size.width * scale).round() as usize).clamp(1, 256);
    let h = ((size.height * scale).round() as usize).clamp(1, 256);
    let mut rgba = vec![0u8; w * h * 4];
    let cs = CGColorSpaceCreateDeviceRGB();
    // kCGImageAlphaPremultipliedLast | kCGBitmapByteOrder32Big → 메모리 순서 R,G,B,A
    let ctx = CGBitmapContextCreate(rgba.as_mut_ptr().cast(), w, h, 8, w * 4, cs, 1 | (4 << 12));
    CGColorSpaceRelease(cs);
    if ctx.is_null() {
        return None;
    }
    let rect = CGRect { origin: CGPoint { x: 0.0, y: 0.0 }, size: CGSize { width: w as f64, height: h as f64 } };
    CGContextDrawImage(ctx, rect, cg.0);
    CGContextRelease(ctx);
    // 미리 곱해진 알파 → 일반 알파
    for px in rgba.chunks_exact_mut(4) {
        let a = px[3] as u32;
        if a > 0 && a < 255 {
            for c in &mut px[..3] {
                *c = ((*c as u32 * 255 + a / 2) / a).min(255) as u8;
            }
        }
    }
    let sx = w as f64 / size.width;
    let sy = h as f64 / size.height;
    Some(CursorImage {
        width: w as u32,
        height: h as u32,
        hot_x: ((hot.x * sx).round() as u32).min(w as u32 - 1),
        hot_y: ((hot.y * sy).round() as u32).min(h as u32 - 1),
        rgba,
    })
}

// ── 캡처 ─────────────────────────────────────────────

pub struct Capturer {
    pub width: u32,
    pub height: u32,
    stream: Retained<AnyObject>,
    _output: Retained<StreamOutput>,
    queue: *mut c_void,
    shared: Arc<Shared>,
    current: Option<PixelBuffer>,
    full_dirty: bool,
    dirty: Vec<IRect>,
    cursor: CursorWatcher,
    pointer_sent: bool,
    /// 캡처를 시작할 때의 모니터와 해상도, 다음에 확인할 시각
    monitor: Monitor,
    pixels: Option<(usize, usize)>,
    check_mode_at: Instant,
}

extern "C" {
    pub(super) fn dispatch_release(object: *mut c_void);
}

/// 캡처 시작. `div` 가 2 이면 ScreenCaptureKit 이 GPU 에서 절반 크기로 줄여서 보낸다
/// (CPU 변환량이 1/4). 반환: (캡처, 실제로 줄인 배율)
pub fn open(m: &Monitor, div: u32) -> Result<(Capturer, u32), String> {
    let div = div.clamp(1, 2);
    Capturer::new(m, div).map(|c| (c, div))
}

impl Capturer {
    fn new(m: &Monitor, div: u32) -> Result<Self, String> {
        if sck().is_none() {
            return Err("ScreenCaptureKit 을 쓸 수 없습니다 (macOS 12.3 이상 필요)".into());
        }
        if !screen_access(true) {
            // 권한이 없을 때 계속 시스템 창을 두드리지 않도록 5초에 한 번만 실제로 시도
            let mut last = LAST_DENIED.lock().unwrap();
            if last.is_some_and(|t| t.elapsed() < Duration::from_secs(5)) {
                return Err(PERMISSION_HINT.into());
            }
            *last = Some(Instant::now());
        }
        autoreleasepool(|_| unsafe { Self::create(m, div.max(1) as i32) })
    }

    unsafe fn create(m: &Monitor, div: i32) -> Result<Self, String> {
        let content = shareable_content()?;
        let displays: *mut AnyObject = msg_send![&*content.0, displays];
        let displays = displays.as_ref().ok_or("디스플레이 목록 없음")?;
        let count: usize = msg_send![displays, count];
        let mut display: Option<&AnyObject> = None;
        for i in 0..count {
            let d: *mut AnyObject = msg_send![displays, objectAtIndex: i];
            if let Some(d) = d.as_ref() {
                let id: u32 = msg_send![d, displayID];
                if id == m.id {
                    display = Some(d);
                }
            }
        }
        let display = display.ok_or_else(|| format!("캡처할 디스플레이를 찾을 수 없습니다 ({})", m.name))?;

        let width = ((m.rect.width() / div) & !1).max(2) as usize;
        let height = ((m.rect.height() / div) & !1).max(2) as usize;

        let nsarray = AnyClass::get(c"NSArray").ok_or("NSArray 없음")?;
        let empty: *mut AnyObject = msg_send![nsarray, array];
        let filter_cls = AnyClass::get(c"SCContentFilter").ok_or("SCContentFilter 없음")?;
        let filter: Allocated<AnyObject> = msg_send![filter_cls, alloc];
        let filter: Option<Retained<AnyObject>> =
            msg_send![filter, initWithDisplay: display, excludingWindows: empty];
        let filter = filter.ok_or("SCContentFilter 생성 실패")?;

        let cfg_cls = AnyClass::get(c"SCStreamConfiguration").ok_or("SCStreamConfiguration 없음")?;
        let cfg: Option<Retained<AnyObject>> = msg_send![cfg_cls, new];
        let cfg = cfg.ok_or("SCStreamConfiguration 생성 실패")?;
        let _: () = msg_send![&*cfg, setWidth: width];
        let _: () = msg_send![&*cfg, setHeight: height];
        // kCVPixelFormatType_32BGRA
        let _: () = msg_send![&*cfg, setPixelFormat: 0x4247_5241u32];
        let _: () = msg_send![&*cfg, setMinimumFrameInterval: CMTime::new(1, 60)];
        let _: () = msg_send![&*cfg, setShowsCursor: Bool::NO];
        let _: () = msg_send![&*cfg, setQueueDepth: 5isize];

        let pt_scale = width as f64 / m.points.size.width.max(1.0);
        let shared = Arc::new(Shared { state: Mutex::new(State::default()), cv: Condvar::new(), pt_scale });
        let output = StreamOutput::new(shared.clone());

        let stream_cls = AnyClass::get(c"SCStream").ok_or("SCStream 없음")?;
        let stream: Allocated<AnyObject> = msg_send![stream_cls, alloc];
        let stream: Option<Retained<AnyObject>> =
            msg_send![stream, initWithFilter: &*filter, configuration: &*cfg, delegate: &*output];
        let stream = stream.ok_or("SCStream 생성 실패")?;

        let queue = dispatch_queue_create(c"miles.capture".as_ptr(), null());
        let mut err: *mut AnyObject = null_mut();
        let ok: Bool = msg_send![
            &*stream,
            addStreamOutput: &*output,
            type: 0isize,
            sampleHandlerQueue: queue as *mut AnyObject,
            error: &mut err
        ];
        if !ok.as_bool() {
            dispatch_release(queue);
            return Err(describe_error(err).unwrap_or_else(|| "캡처 출력 연결 실패".into()));
        }

        let started = wait_error_block(
            |b| {
                let _: () = msg_send![&*stream, startCaptureWithCompletionHandler: b];
            },
            Duration::from_secs(5),
        );
        if let Err(e) = started {
            dispatch_release(queue);
            return Err(format!("화면 캡처 시작 실패: {e}"));
        }
        // 커서 이미지는 원래 화면 배율(Retina 2배)로 만든다 (클라이언트가 실제 크기로 보여줌)
        let scale = m.rect.width() as f64 / m.points.size.width.max(1.0);
        log!(
            "ScreenCaptureKit 캡처: {} → {}x{} 픽셀{}",
            m.name,
            width,
            height,
            if div > 1 { " (GPU 에서 절반으로 축소)" } else { "" }
        );
        Ok(Capturer {
            width: width as u32,
            height: height as u32,
            stream,
            _output: output,
            queue,
            shared,
            current: None,
            full_dirty: true,
            dirty: Vec::new(),
            cursor: CursorWatcher { next: Instant::now(), scale, failed: 0 },
            pointer_sent: false,
            monitor: m.clone(),
            pixels: pixels(m.id),
            check_mode_at: Instant::now(),
        })
    }

    /// 캡처를 시작한 뒤 해상도나 모니터 배치가 바뀌었는지 (0.25초마다 확인).
    /// SCStream 은 해상도가 바뀌어도 처음 정한 크기로 늘리거나 줄여서 계속 보내므로 그림만 봐서는 알 수 없다
    fn mode_changed(&mut self) -> bool {
        let now = Instant::now();
        if now < self.check_mode_at {
            return false;
        }
        self.check_mode_at = now + Duration::from_millis(250);
        pixels(self.monitor.id) != self.pixels || unsafe { CGDisplayBounds(self.monitor.id) } != self.monitor.points
    }

    pub fn has_image(&self) -> bool {
        self.current.is_some()
    }

    pub fn has_dirty(&self) -> bool {
        self.current.is_some() && (self.full_dirty || !self.dirty.is_empty())
    }

    pub fn take_dirty(&mut self) -> Dirty {
        let d = Dirty { full: self.full_dirty, rects: std::mem::take(&mut self.dirty) };
        self.full_dirty = false;
        d
    }

    /// 다음 화면 변경을 최대 `timeout_ms` 동안 기다린다. 변경이 없으면 `Ok(None)`.
    /// 커서는 영상에 없으므로 기다리는 동안에도 60ms 마다 모양을 확인한다.
    pub fn acquire(&mut self, timeout_ms: u32) -> Result<Option<FrameEvent>, CaptureError> {
        let deadline = Instant::now() + Duration::from_millis(timeout_ms as u64);
        let mut ev = FrameEvent::default();
        if !self.pointer_sent {
            self.pointer_sent = true;
            ev.pointer = Some((0, 0, true));
        }
        loop {
            if self.mode_changed() {
                return Err(CaptureError::AccessLost);
            }
            ev.shape = ev.shape.take().or_else(|| self.cursor.poll());
            let latest = {
                let mut st = self.shared.state.lock().unwrap();
                if let Some(why) = st.stopped.take() {
                    return Err(CaptureError::Other(format!("캡처 중단: {why}")));
                }
                if !st.fresh && ev.shape.is_none() && ev.pointer.is_none() {
                    let now = Instant::now();
                    if now < deadline {
                        let wait = (deadline - now).min(Duration::from_millis(60));
                        st = self.shared.cv.wait_timeout(st, wait).unwrap().0;
                    }
                }
                if st.fresh {
                    st.fresh = false;
                    if st.full {
                        self.full_dirty = true;
                        self.dirty.clear();
                    } else if !self.full_dirty {
                        self.dirty.append(&mut st.dirty);
                        if self.dirty.len() > 192 {
                            self.full_dirty = true;
                            self.dirty.clear();
                        }
                    }
                    st.full = false;
                    st.dirty.clear();
                    st.latest.take()
                } else {
                    None
                }
            };
            if let Some(pb) = latest {
                let (w, h, fmt) = unsafe {
                    (CVPixelBufferGetWidth(pb.0), CVPixelBufferGetHeight(pb.0), CVPixelBufferGetPixelFormatType(pb.0))
                };
                if w as u32 != self.width || h as u32 != self.height || fmt != 0x4247_5241 {
                    return Err(CaptureError::AccessLost);
                }
                self.current = Some(pb);
                ev.image_updated = true;
            }
            if ev.image_updated || ev.shape.is_some() || ev.pointer.is_some() {
                return Ok(Some(ev));
            }
            if Instant::now() >= deadline {
                return Ok(None);
            }
        }
    }

    /// 마지막 프레임(BGRA)을 그대로 `f` 에 넘긴다. 복사 없이 CVPixelBuffer 를 잠가서 읽는다.
    pub fn readback<R>(&mut self, _full: bool, _regions: &[IRect], f: impl FnOnce(&[u8], usize) -> R) -> Result<R, String> {
        let pb = self.current.as_ref().ok_or("프레임 없음")?.0;
        unsafe {
            // kCVPixelBufferLock_ReadOnly
            if CVPixelBufferLockBaseAddress(pb, 1) != 0 {
                return Err("프레임 잠금 실패".into());
            }
            let base = CVPixelBufferGetBaseAddress(pb) as *const u8;
            let pitch = CVPixelBufferGetBytesPerRow(pb);
            let h = CVPixelBufferGetHeight(pb);
            let r = if base.is_null() {
                Err("프레임 주소 없음".to_string())
            } else {
                Ok(f(std::slice::from_raw_parts(base, pitch * h), pitch))
            };
            CVPixelBufferUnlockBaseAddress(pb, 1);
            r
        }
    }
}

impl Drop for Capturer {
    fn drop(&mut self) {
        autoreleasepool(|_| unsafe {
            let stream = &self.stream;
            let _ = wait_error_block(
                |b| {
                    let _: () = msg_send![&**stream, stopCaptureWithCompletionHandler: b];
                },
                Duration::from_secs(2),
            );
            dispatch_release(self.queue);
        });
        self.current = None;
    }
}
