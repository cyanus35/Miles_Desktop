//! 모니터 해상도 읽기와 바꾸기.
//!
//! 바꾼 해상도는 이 프로그램이 실행되는 동안만 유지된다: 호스트가 갑자기 꺼져도 시스템이 원래대로 되돌린다.

use std::ptr::null;

use super::ffi::*;
use crate::resolution::{Display, Mode};

#[derive(Default)]
pub struct System;

fn mode(m: CFTypeRef) -> Mode {
    unsafe {
        Mode {
            width: CGDisplayModeGetPixelWidth(m) as u32,
            height: CGDisplayModeGetPixelHeight(m) as u32,
            desk_w: CGDisplayModeGetWidth(m) as u32,
            desk_h: CGDisplayModeGetHeight(m) as u32,
            hz: CGDisplayModeGetRefreshRate(m).round() as u32,
            id: CGDisplayModeGetIODisplayModeID(m),
        }
    }
}

/// 모니터가 지원하는 모드마다 `f` 를 부른다. `f` 가 값을 돌려주면 거기서 멈춘다
fn each_mode<R>(display: CGDirectDisplayID, mut f: impl FnMut(CFTypeRef) -> Option<R>) -> Option<R> {
    unsafe {
        // 이 옵션이 없으면 같은 크기의 HiDPI/일반 모드 가운데 하나만 나온다
        let options = cf_dict(&[(kCGDisplayShowDuplicateLowResolutionModes, kCFBooleanTrue)]);
        let list = CGDisplayCopyAllDisplayModes(display, options);
        CFRelease(options);
        if list.is_null() {
            return None;
        }
        let found = (0..CFArrayGetCount(list)).find_map(|i| f(CFArrayGetValueAtIndex(list, i)));
        CFRelease(list);
        found
    }
}

impl Display for System {
    fn current(&self, monitor: &str) -> Option<Mode> {
        let id = monitor.parse().ok()?;
        unsafe {
            let m = CGDisplayCopyDisplayMode(id);
            if m.is_null() {
                return None;
            }
            let now = mode(m);
            CGDisplayModeRelease(m);
            Some(now)
        }
    }

    fn modes(&self, monitor: &str) -> Vec<Mode> {
        let mut all = Vec::new();
        let Ok(id) = monitor.parse() else { return all };
        // 돌려 쓰는 모니터는 모드의 가로·세로가 보이는 방향과 다를 수 있어 바꾸지 않는다
        if unsafe { CGDisplayRotation(id) } != 0.0 {
            return all;
        }
        each_mode(id, |m| {
            if unsafe { CGDisplayModeIsUsableForDesktopGUI(m) } {
                all.push(mode(m));
            }
            None::<()>
        });
        all
    }

    fn set(&self, monitor: &str, to: &Mode) -> Result<(), String> {
        let id = monitor.parse().map_err(|_| "모니터를 찾을 수 없습니다")?;
        let set = |m| unsafe { CGDisplaySetDisplayMode(id, m, null()) };
        match each_mode(id, |m| (mode(m) == *to).then(|| set(m))) {
            Some(0) => Ok(()),
            Some(e) => Err(format!("오류 {e}")),
            None => Err("모니터가 지원하지 않는 해상도입니다".into()),
        }
    }
}
