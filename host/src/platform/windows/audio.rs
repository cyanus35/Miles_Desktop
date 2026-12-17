//! WASAPI 루프백: 기본 출력 장치로 나가는 소리를 그대로 받는다 (스피커 소리는 그대로 난다).

use std::time::{Duration, Instant};

use windows::Win32::Media::Audio::{
    eConsole, eRender, IAudioCaptureClient, IAudioClient, IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator,
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
    AUDCLNT_STREAMFLAGS_LOOPBACK, AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, WAVEFORMATEX,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_ALL, COINIT_MULTITHREADED,
};

use miles_common::audio::{CHANNELS, SAMPLE_RATE};

const WAVE_FORMAT_IEEE_FLOAT: u16 = 3;

pub struct AudioCapture {
    /// 로그용 설명
    pub name: String,
    devices: IMMDeviceEnumerator,
    device_id: String,
    client: IAudioClient,
    capture: IAudioCaptureClient,
    next_check: Instant,
}

fn default_device(devices: &IMMDeviceEnumerator) -> Result<(IMMDevice, String), String> {
    unsafe {
        let dev = devices
            .GetDefaultAudioEndpoint(eRender, eConsole)
            .map_err(|_| "소리 출력 장치가 없습니다".to_string())?;
        let id = dev.GetId().map_err(|e| e.to_string())?;
        let s = id.to_string().unwrap_or_default();
        CoTaskMemFree(Some(id.0 as *const _));
        Ok((dev, s))
    }
}

impl AudioCapture {
    pub fn open() -> Result<Self, String> {
        Self::create().map_err(|e| e.to_string())
    }

    fn create() -> Result<Self, String> {
        let e = |e: windows::core::Error| e.to_string();
        unsafe {
            // 이 스레드에서 이미 초기화했으면 S_FALSE: 어느 쪽이든 쓸 수 있다
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).map_err(e)?;
            let (dev, device_id) = default_device(&devices)?;
            let client: IAudioClient = dev.Activate(CLSCTX_ALL, None).map_err(e)?;
            let align = (CHANNELS * 4) as u16;
            let fmt = WAVEFORMATEX {
                wFormatTag: WAVE_FORMAT_IEEE_FLOAT,
                nChannels: CHANNELS as u16,
                nSamplesPerSec: SAMPLE_RATE,
                nAvgBytesPerSec: SAMPLE_RATE * align as u32,
                nBlockAlign: align,
                wBitsPerSample: 32,
                cbSize: 0,
            };
            // AUTOCONVERTPCM: 장치가 44.1kHz 나 5.1 채널이어도 윈도우가 48kHz 스테레오로 바꿔 준다
            client
                .Initialize(
                    AUDCLNT_SHAREMODE_SHARED,
                    AUDCLNT_STREAMFLAGS_LOOPBACK
                        | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
                        | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
                    2_000_000, // 200ms (100ns 단위)
                    0,
                    &fmt,
                    None,
                )
                .map_err(e)?;
            let capture: IAudioCaptureClient = client.GetService().map_err(e)?;
            client.Start().map_err(e)?;
            Ok(AudioCapture {
                name: "기본 출력 장치".into(),
                devices,
                device_id,
                client,
                capture,
                next_check: Instant::now() + Duration::from_secs(1),
            })
        }
    }

    /// 새로 들어온 소리를 `out` 뒤에 붙인다. 없으면 잠깐(약 10ms) 기다린다.
    pub fn read(&mut self, out: &mut Vec<f32>) -> Result<(), String> {
        std::thread::sleep(Duration::from_millis(10));
        if Instant::now() >= self.next_check {
            self.next_check = Instant::now() + Duration::from_secs(1);
            let (_, id) = default_device(&self.devices)?;
            if id != self.device_id {
                return Err("기본 출력 장치가 바뀜".into());
            }
        }
        unsafe {
            while self.capture.GetNextPacketSize().map_err(|e| e.to_string())? > 0 {
                let mut data = std::ptr::null_mut();
                let (mut frames, mut flags) = (0u32, 0u32);
                self.capture.GetBuffer(&mut data, &mut frames, &mut flags, None, None).map_err(|e| e.to_string())?;
                let n = frames as usize * CHANNELS;
                if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null() {
                    out.resize(out.len() + n, 0.0);
                } else {
                    out.extend_from_slice(std::slice::from_raw_parts(data as *const f32, n));
                }
                self.capture.ReleaseBuffer(frames).map_err(|e| e.to_string())?;
            }
        }
        Ok(())
    }
}

impl Drop for AudioCapture {
    fn drop(&mut self) {
        unsafe {
            let _ = self.client.Stop();
        }
    }
}
