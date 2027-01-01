//! ScreenCaptureKit 기반 화면 캡처 (macOS 12.3 이상).
//!
//! - SCStream 이 화면이 바뀔 때만 프레임을 보낸다 (정지 화면이면 거의 0 부하)
//! - 크기를 줄이고 인코더가 쓰는 형식(420v)으로 바꾸는 일은 시스템이 GPU 로 한다.
//!   받은 CVPixelBuffer 를 인코더에 그대로 넘기므로 CPU 는 픽셀을 만지지 않는다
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
use objc2::{define_class, msg_send, sel, AnyThread, ClassType, DefinedClass};
use objc2_foundation::NSString;

use miles_common::log;

use super::ffi::*;
use crate::size::Want;
use crate::types::{CaptureError, CursorImage, FrameEvent, IRect};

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

// ── 프레임 수신 객체 (SCStreamOutput) ─────────────────────

/// 화면에서 받은 그림 (CVPixelBuffer, CFRetain 된 상태)
pub struct Picture(CVPixelBufferRef);
// SAFETY: CVPixelBuffer 는 스레드 간에 넘겨도 되고, 받은 뒤에는 아무도 내용을 바꾸지 않는다
unsafe impl Send for Picture {}

impl Picture {
    unsafe fn retain(pb: CVPixelBufferRef) -> Picture {
        CFRetain(pb as CFTypeRef);
        Picture(pb)
    }

    pub(super) fn buffer(&self) -> CVPixelBufferRef {
        self.0
    }

    pub(super) fn size(&self) -> (u32, u32) {
        unsafe { (CVPixelBufferGetWidth(self.0) as u32, CVPixelBufferGetHeight(self.0) as u32) }
    }
}

impl Drop for Picture {
    fn drop(&mut self) {
        unsafe { CFRelease(self.0 as CFTypeRef) };
    }
}

#[derive(Default)]
struct State {
    /// 새로 받아서 아직 가져가지 않은 그림과, 그동안 받은 장수
    latest: Option<Picture>,
    updates: u32,
    /// 그림을 하나라도 받았음
    started: bool,
    stopped: Option<String>,
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    cv: Condvar,
}

impl Shared {
    fn on_sample(&self, sb: *mut c_void, kind: isize) {
        // 0 = SCStreamOutputTypeScreen
        if kind != 0 || sb.is_null() || unsafe { CMSampleBufferIsValid(sb) } == 0 {
            return;
        }
        let Some(k) = sck() else { return };
        let mut changed = true;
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
                // 바뀐 곳의 목록이 비어 있으면 앞의 그림과 똑같다
                if !k.dirty_key.is_null() {
                    let rects = CFDictionaryGetValue(info, k.dirty_key);
                    changed = rects.is_null() || CFArrayGetCount(rects) > 0;
                }
            }
        }
        let pb = unsafe { CMSampleBufferGetImageBuffer(sb) };
        if pb.is_null() {
            return;
        }
        DELIVERED.store(true, Ordering::Relaxed);
        let mut st = self.state.lock().unwrap();
        if changed || !st.started {
            st.started = true;
            st.latest = Some(unsafe { Picture::retain(pb) });
            st.updates += 1;
            drop(st);
            self.cv.notify_all();
        }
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
            DELIVERED.store(false, Ordering::Relaxed);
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
/// 화면 캡처가 그림을 받은 적이 있다 = 권한이 있다
static DELIVERED: AtomicBool = AtomicBool::new(false);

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

/// 화면 및 시스템 오디오 녹음 권한이 있는지. 시스템의 답은 프로그램이 시작할 때의 것이라, 그 뒤에 권한을 켰으면
/// 화면이 실제로 오는지로 안다 (권한 창을 다시 띄우지 않는다)
pub(super) fn recording_allowed() -> bool {
    DELIVERED.load(Ordering::Relaxed) || screen_access(false)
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
    stream: Retained<AnyObject>,
    _output: Retained<StreamOutput>,
    queue: *mut c_void,
    shared: Arc<Shared>,
    /// 보낼 그림의 크기
    size: (u32, u32),
    /// 마지막 그림과, 그것을 아직 보내지 않았는지
    latest: Option<Picture>,
    changed: bool,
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

/// 시스템이 GPU 로 줄여 주므로 어떤 크기로든 받을 수 있다
pub const ANY_SIZE: bool = true;

/// 시스템이 설정한 장수에 맞춰 화면을 보내 준다 (minimumFrameInterval)
pub const PACED: bool = true;

/// 캡처 시작. 화면은 보낼 크기로 줄어든 채로 온다
pub fn open(m: &Monitor, want: &Want) -> Result<Capturer, String> {
    Capturer::new(m, want)
}

/// 화면을 420v 로 바꿀 때의 색 계산법: BT.709 (클라이언트가 늘 이것으로 푼다)
fn color_matrix() -> CFStringRef {
    let h = load_framework(c"/System/Library/Frameworks/CoreGraphics.framework/CoreGraphics");
    let k = framework_const(h, c"kCGDisplayStreamYCbCrMatrix_ITU_R_709_2");
    if k.is_null() {
        unsafe { kCVImageBufferYCbCrMatrix_ITU_R_709_2 }
    } else {
        k
    }
}

impl Capturer {
    fn new(m: &Monitor, want: &Want) -> Result<Self, String> {
        if sck().is_none() {
            return Err("ScreenCaptureKit 을 쓸 수 없습니다 (macOS 12.3 이상 필요)".into());
        }
        if !recording_allowed() && !screen_access(true) {
            // 권한이 없을 때 계속 시스템 창을 두드리지 않도록 5초에 한 번만 실제로 시도
            let mut last = LAST_DENIED.lock().unwrap();
            if last.is_some_and(|t| t.elapsed() < Duration::from_secs(5)) {
                return Err(PERMISSION_HINT.into());
            }
            *last = Some(Instant::now());
        }
        autoreleasepool(|_| unsafe { Self::create(m, want) })
    }

    unsafe fn create(m: &Monitor, want: &Want) -> Result<Self, String> {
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

        let screen = (m.rect.width().max(2) as u32, m.rect.height().max(2) as u32);
        let size = want.frame(screen, ANY_SIZE);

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
        let _: () = msg_send![&*cfg, setWidth: size.0 as usize];
        let _: () = msg_send![&*cfg, setHeight: size.1 as usize];
        // 짝수로 맞추느라 비율이 조금 달라져도 검은 줄이 생기지 않도록 꽉 채운다 (macOS 14 이상)
        let can_fill: Bool = msg_send![&*cfg, respondsToSelector: sel!(setPreservesAspectRatio:)];
        if can_fill.as_bool() {
            let _: () = msg_send![&*cfg, setPreservesAspectRatio: Bool::NO];
        }
        let _: () = msg_send![&*cfg, setPixelFormat: NV12];
        let _: () = msg_send![&*cfg, setColorMatrix: CFStringArg(color_matrix())];
        // 정한 간격보다 조금이라도 일찍 바뀐 화면은 건너뛰므로 한 장 간격보다 조금 짧게 정한다
        let _: () = msg_send![&*cfg, setMinimumFrameInterval: CMTime::new(9, want.fps as i32 * 10)];
        let _: () = msg_send![&*cfg, setShowsCursor: Bool::NO];
        // 인코더와 이 프로그램이 한 장씩 붙잡고 있어도 시스템이 다음 화면을 그릴 자리가 남도록
        let _: () = msg_send![&*cfg, setQueueDepth: 6isize];

        let shared = Arc::<Shared>::default();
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
        // 커서 그림은 화면 배율(Retina 2배)로 만들되, 화면이 기기에서 더 작게 보이면 함께 줄인다
        // (클라이언트는 커서를 받은 픽셀 그대로 보여 준다)
        let points = m.points.size;
        let fit = |len: u16, points: f64| if len == 0 { f64::MAX } else { len as f64 / points.max(1.0) };
        let scale = (m.rect.width() as f64 / points.width.max(1.0))
            .min(fit(want.screen.0, points.width))
            .min(fit(want.screen.1, points.height));
        log!("ScreenCaptureKit 캡처: {} → {}x{} 픽셀", m.name, size.0, size.1);
        Ok(Capturer {
            stream,
            _output: output,
            queue,
            shared,
            size,
            latest: None,
            changed: false,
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

    /// 맥은 모니터가 없으면 그릴 화면도 없다 (윈도우에서는 그래도 그리게 할 수 있다)
    pub fn draw_alone(&mut self) -> Option<(u32, u32)> {
        None
    }

    pub fn has_image(&self) -> bool {
        self.latest.is_some()
    }

    pub fn has_dirty(&self) -> bool {
        self.changed
    }

    /// 보낼 그림의 크기
    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    /// 그 그림에 담긴 화면의 픽셀 수
    pub fn shown(&self) -> (u32, u32) {
        (self.monitor.rect.width().max(2) as u32, self.monitor.rect.height().max(2) as u32)
    }

    /// 인코더에 넘길 그림
    pub fn picture(&mut self) -> Result<&Picture, String> {
        self.changed = false;
        self.latest.as_ref().ok_or_else(|| "프레임 없음".into())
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
            let (latest, updates) = {
                let mut st = self.shared.state.lock().unwrap();
                if let Some(why) = st.stopped.take() {
                    return Err(CaptureError::Other(format!("캡처 중단: {why}")));
                }
                if st.latest.is_none() && ev.shape.is_none() && ev.pointer.is_none() {
                    let now = Instant::now();
                    if now < deadline {
                        let wait = (deadline - now).min(Duration::from_millis(60));
                        st = self.shared.cv.wait_timeout(st, wait).unwrap().0;
                    }
                }
                (st.latest.take(), std::mem::take(&mut st.updates))
            };
            if let Some(picture) = latest {
                if picture.size() != self.size {
                    return Err(CaptureError::AccessLost);
                }
                self.latest = Some(picture);
                self.changed = true;
                ev.updates = updates;
            }
            if ev.updates > 0 || ev.shape.is_some() || ev.pointer.is_some() {
                return Ok(Some(ev));
            }
            if Instant::now() >= deadline {
                return Ok(None);
            }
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
    }
}
