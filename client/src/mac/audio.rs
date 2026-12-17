//! 기본 출력 AudioUnit 으로 재생 (macOS). 시스템 설정에서 출력 장치를 바꾸면 macOS 가 알아서 옮겨 준다.

use std::ffi::c_void;
use std::ptr::null_mut;
use std::time::Duration;

use miles_common::audio::{CHANNELS, SAMPLE_RATE};

use crate::audio::Shared;

type OSStatus = i32;

#[repr(C)]
struct AudioComponentDescription {
    kind: u32,
    subtype: u32,
    manufacturer: u32,
    flags: u32,
    flags_mask: u32,
}

#[repr(C)]
struct AudioStreamBasicDescription {
    sample_rate: f64,
    format_id: u32,
    format_flags: u32,
    bytes_per_packet: u32,
    frames_per_packet: u32,
    bytes_per_frame: u32,
    channels_per_frame: u32,
    bits_per_channel: u32,
    reserved: u32,
}

#[repr(C)]
struct AudioBuffer {
    channels: u32,
    bytes: u32,
    data: *mut c_void,
}

/// 섞어 쓰는(interleaved) 형식이라 버퍼는 하나뿐이다
#[repr(C)]
struct AudioBufferList {
    count: u32,
    buffers: [AudioBuffer; 1],
}

type RenderProc = unsafe extern "C" fn(
    refcon: *mut c_void,
    flags: *mut u32,
    time: *const c_void,
    bus: u32,
    frames: u32,
    data: *mut AudioBufferList,
) -> OSStatus;

#[repr(C)]
struct RenderCallback {
    proc_: RenderProc,
    refcon: *mut c_void,
}

const fn four(s: &[u8; 4]) -> u32 {
    u32::from_be_bytes(*s)
}

const SCOPE_INPUT: u32 = 1;
const PROPERTY_STREAM_FORMAT: u32 = 8;
const PROPERTY_RENDER_CALLBACK: u32 = 23;
/// kAudioFormatFlagIsFloat | kAudioFormatFlagIsPacked
const FLOAT_PACKED: u32 = 1 | 8;

#[link(name = "AudioUnit", kind = "framework")]
extern "C" {}

#[link(name = "AudioToolbox", kind = "framework")]
extern "C" {
    fn AudioComponentFindNext(after: *mut c_void, desc: *const AudioComponentDescription) -> *mut c_void;
    fn AudioComponentInstanceNew(component: *mut c_void, out: *mut *mut c_void) -> OSStatus;
    fn AudioComponentInstanceDispose(unit: *mut c_void) -> OSStatus;
    fn AudioUnitSetProperty(
        unit: *mut c_void,
        property: u32,
        scope: u32,
        element: u32,
        data: *const c_void,
        size: u32,
    ) -> OSStatus;
    fn AudioUnitInitialize(unit: *mut c_void) -> OSStatus;
    fn AudioUnitUninitialize(unit: *mut c_void) -> OSStatus;
    fn AudioOutputUnitStart(unit: *mut c_void) -> OSStatus;
    fn AudioOutputUnitStop(unit: *mut c_void) -> OSStatus;
}

unsafe extern "C" fn render(
    refcon: *mut c_void,
    _flags: *mut u32,
    _time: *const c_void,
    _bus: u32,
    frames: u32,
    data: *mut AudioBufferList,
) -> OSStatus {
    // SAFETY: play() 가 끝나기 전에 AudioUnit 을 멈추고 없애므로 refcon 은 살아 있다
    let sh = &*(refcon as *const Shared);
    let Some(list) = data.as_mut() else { return 0 };
    let buf = &mut list.buffers[0];
    if !buf.data.is_null() {
        let n = (buf.bytes as usize / 4).min(frames as usize * CHANNELS);
        sh.pull(std::slice::from_raw_parts_mut(buf.data as *mut f32, n));
    }
    0
}

struct Unit(*mut c_void);
impl Drop for Unit {
    fn drop(&mut self) {
        unsafe {
            AudioOutputUnitStop(self.0);
            AudioUnitUninitialize(self.0);
            AudioComponentInstanceDispose(self.0);
        }
    }
}

fn check(what: &str, status: OSStatus) -> Result<(), String> {
    if status == 0 {
        Ok(())
    } else {
        Err(format!("{what} 실패 ({status})"))
    }
}

/// `keep` 이 false 를 줄 때까지 재생
pub fn play(sh: &Shared, mut keep: impl FnMut() -> bool) -> Result<(), String> {
    unsafe {
        let desc = AudioComponentDescription {
            kind: four(b"auou"),
            subtype: four(b"def "),
            manufacturer: four(b"appl"),
            flags: 0,
            flags_mask: 0,
        };
        let component = AudioComponentFindNext(null_mut(), &desc);
        if component.is_null() {
            return Err("소리 출력 장치가 없습니다".into());
        }
        let mut raw = null_mut();
        check("소리 출력 열기", AudioComponentInstanceNew(component, &mut raw))?;
        let unit = Unit(raw);
        let frame = (CHANNELS * 4) as u32;
        let fmt = AudioStreamBasicDescription {
            sample_rate: SAMPLE_RATE as f64,
            format_id: four(b"lpcm"),
            format_flags: FLOAT_PACKED,
            bytes_per_packet: frame,
            frames_per_packet: 1,
            bytes_per_frame: frame,
            channels_per_frame: CHANNELS as u32,
            bits_per_channel: 32,
            reserved: 0,
        };
        check(
            "소리 형식 설정",
            AudioUnitSetProperty(
                unit.0,
                PROPERTY_STREAM_FORMAT,
                SCOPE_INPUT,
                0,
                (&fmt as *const AudioStreamBasicDescription).cast(),
                std::mem::size_of_val(&fmt) as u32,
            ),
        )?;
        let callback = RenderCallback { proc_: render, refcon: sh as *const Shared as *mut c_void };
        check(
            "소리 콜백 설정",
            AudioUnitSetProperty(
                unit.0,
                PROPERTY_RENDER_CALLBACK,
                SCOPE_INPUT,
                0,
                (&callback as *const RenderCallback).cast(),
                std::mem::size_of_val(&callback) as u32,
            ),
        )?;
        check("소리 출력 준비", AudioUnitInitialize(unit.0))?;
        check("소리 출력 시작", AudioOutputUnitStart(unit.0))?;
        while keep() {
            std::thread::sleep(Duration::from_millis(100));
        }
        drop(unit);
    }
    Ok(())
}
