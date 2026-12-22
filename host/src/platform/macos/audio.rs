//! ScreenCaptureKit 소리 캡처 (macOS 13 이상): 이 Mac 에서 나는 소리를 그대로 받는다 (스피커 소리는 그대로 난다).
//!
//! 화면 캡처와 별개의 작은 SCStream 을 하나 더 연다: 모니터를 바꾸거나 화면 캡처를 다시 시작해도
//! 소리는 끊기지 않고, 기기에서 소리를 끄면 이쪽만 멈추면 된다.
//! 권한은 화면 캡처와 같다 (화면 및 시스템 오디오 녹음).

use std::collections::VecDeque;
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use objc2::rc::{autoreleasepool, Allocated, Retained};
use objc2::runtime::{AnyClass, AnyObject, AnyProtocol, Bool, NSObject, NSObjectProtocol};
use objc2::{define_class, msg_send, sel, AnyThread, ClassType, DefinedClass};

use miles_common::audio::{CHANNELS, SAMPLE_RATE};
use miles_common::log;

use super::capture::{describe_error, dispatch_release, recording_allowed, sck, shareable_content, wait_error_block};
use super::ffi::*;
use crate::pcm::{planes, stereo, Plane};

/// SCStreamOutputType
const OUTPUT_SCREEN: isize = 0;
const OUTPUT_AUDIO: isize = 1;

/// 받아 가지 않은 소리는 최대 1초만 모아 둔다
const MAX_BUFFERED: usize = SAMPLE_RATE as usize * CHANNELS;

#[derive(Default)]
struct State {
    pcm: VecDeque<f32>,
    stopped: Option<String>,
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    cv: Condvar,
    /// 받은 소리의 형식(또는 읽지 못한 이유)을 로그에 적었음
    noted: AtomicBool,
}

impl Shared {
    fn on_sample(&self, sb: *mut c_void, kind: isize) {
        if kind != OUTPUT_AUDIO || sb.is_null() || unsafe { CMSampleBufferIsValid(sb) } == 0 {
            return;
        }
        let (format, pcm) = unsafe { stereo_samples(sb) };
        if !self.noted.swap(true, Ordering::Relaxed) {
            match &pcm {
                Ok(_) => log!("소리 캡처: {format}"),
                Err(e) => log!("캡처한 소리를 읽을 수 없습니다: {e} ({format})"),
            }
        }
        let Ok(pcm) = pcm else { return };
        let mut st = self.state.lock().unwrap();
        st.pcm.extend(pcm);
        let extra = st.pcm.len().saturating_sub(MAX_BUFFERED);
        st.pcm.drain(..extra);
        drop(st);
        self.cv.notify_all();
    }

    fn stop(&self, why: String) {
        self.state.lock().unwrap().stopped = Some(why);
        self.cv.notify_all();
    }
}

/// CMSampleBuffer(f32 PCM) → (형식 설명, L, R, L, R …)
unsafe fn stereo_samples(sb: *mut c_void) -> (String, Result<Vec<f32>, String>) {
    let frames = CMSampleBufferGetNumSamples(sb).max(0) as usize;
    let desc = CMSampleBufferGetFormatDescription(sb);
    let f = if desc.is_null() { None } else { CMAudioFormatDescriptionGetStreamBasicDescription(desc).as_ref() };
    let Some(f) = f else {
        return (format!("{frames}개씩"), Err("형식 정보 없음".into()));
    };
    let format = format!(
        "{:.0}Hz {}채널 {}비트, {frames}개씩, 표시 {:#x}",
        f.sample_rate, f.channels_per_frame, f.bits_per_channel, f.format_flags
    );
    if f.format_flags & kAudioFormatFlagIsFloat == 0 || f.bits_per_channel != 32 {
        return (format, Err("모르는 형식".into()));
    }
    let pcm = from_buffer_list(sb, frames).or_else(|list| {
        let planar = f.format_flags & kAudioFormatFlagIsNonInterleaved != 0;
        from_data_buffer(sb, frames, f.channels_per_frame as usize, planar).map_err(|data| format!("{list}, {data}"))
    });
    (format, pcm)
}

/// 채널별 버퍼 목록으로 읽는다
unsafe fn from_buffer_list(sb: *mut c_void, frames: usize) -> Result<Vec<f32>, String> {
    // 채널이 따로따로(planar) 오므로 버퍼가 여러 개일 수 있다
    let mut list = AudioBufferList { count: 0, buffers: [AudioBuffer { channels: 0, bytes: 0, data: null_mut() }; 8] };
    let mut block: *mut c_void = null_mut();
    let err = CMSampleBufferGetAudioBufferListWithRetainedBlockBuffer(
        sb,
        null_mut(),
        &mut list,
        std::mem::size_of::<AudioBufferList>(),
        null(),
        null(),
        0,
        &mut block,
    );
    if err != 0 {
        return Err(format!("버퍼 목록 오류 {err}"));
    }
    let buffers: Vec<Plane> = list.buffers[..(list.count as usize).min(8)]
        .iter()
        .filter(|b| !b.data.is_null())
        .map(|b| Plane {
            data: std::slice::from_raw_parts(b.data as *const f32, b.bytes as usize / 4),
            channels: b.channels as usize,
        })
        .collect();
    let out = stereo(&buffers, frames);
    if !block.is_null() {
        CFRelease(block as CFTypeRef);
    }
    if out.is_empty() && frames > 0 {
        return Err(format!("버퍼 {}개에 소리 없음", list.count));
    }
    Ok(out)
}

/// 채널이 모두 들어 있는 데이터 한 덩어리로 읽는다
unsafe fn from_data_buffer(sb: *mut c_void, frames: usize, channels: usize, planar: bool) -> Result<Vec<f32>, String> {
    let bb = CMSampleBufferGetDataBuffer(sb);
    if bb.is_null() {
        return Err("데이터 없음".into());
    }
    let mut data = vec![0f32; CMBlockBufferGetDataLength(bb) / 4];
    let err = CMBlockBufferCopyDataBytes(bb, 0, data.len() * 4, data.as_mut_ptr().cast());
    if err != 0 {
        return Err(format!("데이터 읽기 오류 {err}"));
    }
    match stereo(&planes(&data, channels, planar), frames) {
        out if out.is_empty() => Err(format!("데이터 {}개에 소리 없음", data.len())),
        out => Ok(out),
    }
}

struct OutputIvars {
    shared: Arc<Shared>,
}

define_class!(
    // SAFETY: NSObject 는 서브클래스 제약이 없고, AudioOutput 은 Drop 을 구현하지 않는다
    #[unsafe(super(NSObject))]
    #[name = "MilesDesktopAudioOutput"]
    #[ivars = OutputIvars]
    struct AudioOutput;

    impl AudioOutput {
        #[unsafe(method(stream:didOutputSampleBuffer:ofType:))]
        fn did_output(&self, _stream: *mut AnyObject, sample: CMSampleBufferRef, kind: isize) {
            self.ivars().shared.on_sample(sample.0, kind);
        }

        #[unsafe(method(stream:didStopWithError:))]
        fn did_stop(&self, _stream: *mut AnyObject, error: *mut AnyObject) {
            self.ivars().shared.stop(describe_error(error).unwrap_or_else(|| "소리 캡처가 멈췄습니다".into()));
        }
    }

    unsafe impl NSObjectProtocol for AudioOutput {}
);

impl AudioOutput {
    fn new(shared: Arc<Shared>) -> Retained<Self> {
        static PROTOCOLS: std::sync::Once = std::sync::Once::new();
        PROTOCOLS.call_once(|| {
            let cls = AudioOutput::class() as *const AnyClass as *mut AnyClass;
            for name in [c"SCStreamOutput", c"SCStreamDelegate"] {
                if let Some(p) = AnyProtocol::get(name) {
                    unsafe { objc2::ffi::class_addProtocol(cls, p) };
                }
            }
        });
        let this = Self::alloc().set_ivars(OutputIvars { shared });
        unsafe { msg_send![super(this), init] }
    }
}

pub struct AudioCapture {
    /// 로그용 설명
    pub name: String,
    stream: Retained<AnyObject>,
    _output: Retained<AudioOutput>,
    queue: *mut c_void,
    shared: Arc<Shared>,
}

impl AudioCapture {
    pub fn open() -> Result<Self, String> {
        let supported = sck().is_some()
            && AnyClass::get(c"SCStreamConfiguration").is_some_and(|c| c.instance_method(sel!(setCapturesAudio:)).is_some());
        if !supported {
            return Err("소리 공유는 macOS 13 이상에서 됩니다".into());
        }
        // 권한 안내는 화면 캡처 쪽에서 한다
        if !recording_allowed() {
            return Err("화면 및 시스템 오디오 녹음 권한이 필요합니다".into());
        }
        autoreleasepool(|_| unsafe { Self::create() })
    }

    unsafe fn create() -> Result<Self, String> {
        let content = shareable_content()?;
        let displays: *mut AnyObject = msg_send![&*content.0, displays];
        let displays = displays.as_ref().ok_or("디스플레이 목록 없음")?;
        let display: *mut AnyObject = msg_send![displays, firstObject];
        let display = display.as_ref().ok_or("연결된 디스플레이가 없습니다")?;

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
        let _: () = msg_send![&*cfg, setCapturesAudio: Bool::YES];
        let _: () = msg_send![&*cfg, setSampleRate: SAMPLE_RATE as isize];
        let _: () = msg_send![&*cfg, setChannelCount: CHANNELS as isize];
        // 화면은 쓰지 않으므로 가장 작게, 1초에 한 장만
        let _: () = msg_send![&*cfg, setWidth: 2usize];
        let _: () = msg_send![&*cfg, setHeight: 2usize];
        let _: () = msg_send![&*cfg, setMinimumFrameInterval: CMTime::new(1, 1)];

        let shared = Arc::new(Shared::default());
        let output = AudioOutput::new(shared.clone());
        let stream_cls = AnyClass::get(c"SCStream").ok_or("SCStream 없음")?;
        let stream: Allocated<AnyObject> = msg_send![stream_cls, alloc];
        let stream: Option<Retained<AnyObject>> =
            msg_send![stream, initWithFilter: &*filter, configuration: &*cfg, delegate: &*output];
        let stream = stream.ok_or("SCStream 생성 실패")?;

        let queue = dispatch_queue_create(c"miles.audio".as_ptr(), null());
        // 화면 출력도 연결해 둔다: 받을 곳이 없으면 시스템이 프레임마다 오류를 로그에 남긴다
        for kind in [OUTPUT_AUDIO, OUTPUT_SCREEN] {
            let mut err: *mut AnyObject = null_mut();
            let ok: Bool = msg_send![
                &*stream,
                addStreamOutput: &*output,
                type: kind,
                sampleHandlerQueue: queue as *mut AnyObject,
                error: &mut err
            ];
            if !ok.as_bool() && kind == OUTPUT_AUDIO {
                dispatch_release(queue);
                return Err(describe_error(err).unwrap_or_else(|| "소리 출력 연결 실패".into()));
            }
        }
        let started = wait_error_block(
            |b| {
                let _: () = msg_send![&*stream, startCaptureWithCompletionHandler: b];
            },
            Duration::from_secs(5),
        );
        if let Err(e) = started {
            dispatch_release(queue);
            return Err(format!("소리 캡처 시작 실패: {e}"));
        }
        Ok(AudioCapture { name: "ScreenCaptureKit".into(), stream, _output: output, queue, shared })
    }

    /// 새로 들어온 소리를 `out` 뒤에 붙인다. 없으면 잠깐 기다린다.
    pub fn read(&mut self, out: &mut Vec<f32>) -> Result<(), String> {
        let mut st = self.shared.state.lock().unwrap();
        if st.pcm.is_empty() && st.stopped.is_none() {
            st = self.shared.cv.wait_timeout(st, Duration::from_millis(50)).unwrap().0;
        }
        if let Some(why) = st.stopped.take() {
            return Err(why);
        }
        out.extend(st.pcm.drain(..));
        Ok(())
    }
}

impl Drop for AudioCapture {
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
