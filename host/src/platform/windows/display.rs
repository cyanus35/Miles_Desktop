//! 모니터 해상도 읽기와 바꾸기.
//!
//! 바꾼 해상도는 윈도우 설정에 저장하지 않는다: 다시 로그인하거나 컴퓨터를 켜면 원래 해상도로 돌아온다.

use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Graphics::Gdi::{
    ChangeDisplaySettingsExW, EnumDisplaySettingsExW, CDS_TEST, CDS_TYPE, DEVMODEW, DISP_CHANGE_SUCCESSFUL,
    DM_DISPLAYFREQUENCY, DM_INTERLACED, DM_PELSHEIGHT, DM_PELSWIDTH, ENUM_CURRENT_SETTINGS, ENUM_DISPLAY_SETTINGS_FLAGS,
    ENUM_DISPLAY_SETTINGS_MODE, ENUM_REGISTRY_SETTINGS,
};

use crate::resolution::{Display, Mode};

#[derive(Default)]
pub struct System;

fn read(monitor: &str, which: ENUM_DISPLAY_SETTINGS_MODE) -> Option<DEVMODEW> {
    let mut dm = DEVMODEW { dmSize: std::mem::size_of::<DEVMODEW>() as u16, ..Default::default() };
    unsafe { EnumDisplaySettingsExW(&HSTRING::from(monitor), which, &mut dm, ENUM_DISPLAY_SETTINGS_FLAGS(0)) }
        .as_bool()
        .then_some(dm)
}

fn mode(dm: &DEVMODEW) -> Mode {
    let (width, height) = (dm.dmPelsWidth, dm.dmPelsHeight);
    Mode { width, height, desk_w: width, desk_h: height, hz: dm.dmDisplayFrequency, id: 0 }
}

impl Display for System {
    fn current(&self, monitor: &str) -> Option<Mode> {
        read(monitor, ENUM_CURRENT_SETTINGS).map(|dm| mode(&dm))
    }

    fn modes(&self, monitor: &str) -> Vec<Mode> {
        (0..)
            .map_while(|i| read(monitor, ENUM_DISPLAY_SETTINGS_MODE(i)))
            .filter(|dm| dm.dmBitsPerPel == 32 && unsafe { dm.Anonymous2.dmDisplayFlags } & DM_INTERLACED.0 == 0)
            .map(|dm| mode(&dm))
            .collect()
    }

    fn set(&self, monitor: &str, to: &Mode) -> Result<(), String> {
        let saved = read(monitor, ENUM_REGISTRY_SETTINGS).map(|dm| mode(&dm));
        let r = if saved.is_some_and(|s| (s.width, s.height) == (to.width, to.height)) {
            // 윈도우 설정에 저장된 해상도로 돌아가면 옆 모니터의 자리까지 원래대로 된다
            unsafe { ChangeDisplaySettingsExW(PCWSTR::null(), None, None, CDS_TYPE(0), None) }
        } else {
            let mut dm = read(monitor, ENUM_CURRENT_SETTINGS).ok_or("모니터를 찾을 수 없습니다")?;
            dm.dmPelsWidth = to.width;
            dm.dmPelsHeight = to.height;
            dm.dmDisplayFrequency = to.hz;
            dm.dmFields = DM_PELSWIDTH | DM_PELSHEIGHT | DM_DISPLAYFREQUENCY;
            let name = HSTRING::from(monitor);
            let change = |flags| unsafe { ChangeDisplaySettingsExW(&name, Some(&dm), None, flags, None) };
            match change(CDS_TEST) {
                DISP_CHANGE_SUCCESSFUL => change(CDS_TYPE(0)),
                e => e,
            }
        };
        if r == DISP_CHANGE_SUCCESSFUL {
            Ok(())
        } else {
            Err(format!("오류 {}", r.0))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 실제 모니터에서 읽기만 한다 (모니터가 없는 환경에서는 건너뜀)
    #[test]
    fn reads_modes() {
        let Ok(monitors) = crate::platform::capture::enumerate_monitors() else { return };
        for m in monitors {
            let now = System.current(&m.key()).unwrap();
            assert_eq!((now.width as i32, now.height as i32), (m.rect.width(), m.rect.height()));
            let modes = System.modes(&m.key());
            assert!(modes.iter().any(|x| (x.width, x.height) == (now.width, now.height)));
        }
        assert!(System.current("없는 모니터").is_none());
        assert!(System.modes("없는 모니터").is_empty());
    }
}
