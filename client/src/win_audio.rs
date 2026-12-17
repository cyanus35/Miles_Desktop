//! WASAPI 공유 모드로 재생 (Windows). 기본 출력 장치가 바뀌면 새 장치로 옮겨 간다.

use std::time::{Duration, Instant};

use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows::Win32::Media::Audio::{
    eConsole, eRender, IAudioClient, IAudioRenderClient, IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator,
    AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
    AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, WAVEFORMATEX,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_ALL, COINIT_MULTITHREADED,
};
use windows::Win32::System::Threading::{
    CreateEventW, GetCurrentThread, SetThreadPriority, WaitForSingleObject, THREAD_PRIORITY_HIGHEST,
};

use miles_common::audio::{CHANNELS, SAMPLE_RATE};

use crate::audio::Shared;

const WAVE_FORMAT_IEEE_FLOAT: u16 = 3;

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

struct Event(HANDLE);
impl Drop for Event {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

struct Running(IAudioClient);
impl Drop for Running {
    fn drop(&mut self) {
        unsafe {
            let _ = self.0.Stop();
        }
    }
}

/// `keep` 이 false 를 줄 때까지 재생
pub fn play(sh: &Shared, mut keep: impl FnMut() -> bool) -> Result<(), String> {
    let e = |e: windows::core::Error| e.to_string();
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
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
        // 장치 형식이 달라도 윈도우가 바꿔 준다. 길이 0 = 장치가 허용하는 가장 짧은 버퍼
        client
            .Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_EVENTCALLBACK
                    | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
                    | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
                0,
                0,
                &fmt,
                None,
            )
            .map_err(e)?;
        let ready = Event(CreateEventW(None, false, false, None).map_err(e)?);
        client.SetEventHandle(ready.0).map_err(e)?;
        let size = client.GetBufferSize().map_err(e)?;
        let render: IAudioRenderClient = client.GetService().map_err(e)?;
        let fill = || -> Result<(), String> {
            let free = size.saturating_sub(client.GetCurrentPadding().map_err(e)?);
            if free > 0 {
                let p = render.GetBuffer(free).map_err(e)?;
                sh.pull(std::slice::from_raw_parts_mut(p as *mut f32, free as usize * CHANNELS));
                render.ReleaseBuffer(free, 0).map_err(e)?;
            }
            Ok(())
        };
        fill()?;
        client.Start().map_err(e)?;
        let _running = Running(client.clone());
        let mut next_check = Instant::now() + Duration::from_secs(1);
        while keep() {
            if WaitForSingleObject(ready.0, 500) == WAIT_OBJECT_0 {
                fill()?;
            }
            if Instant::now() >= next_check {
                next_check = Instant::now() + Duration::from_secs(1);
                if default_device(&devices)?.1 != device_id {
                    return Err("기본 출력 장치가 바뀌어 다시 엽니다".into());
                }
            }
        }
    }
    Ok(())
}
