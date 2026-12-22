//! OS 와 상관없는 공통 자료형 (화면 영역, 좌표 변환, 캡처 결과).

/// 정수 사각형 (오른쪽/아래쪽 끝은 포함하지 않음). Windows RECT 와 같은 모양.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct IRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl IRect {
    pub fn width(&self) -> i32 {
        self.right - self.left
    }
    pub fn height(&self) -> i32 {
        self.bottom - self.top
    }
}

/// 모든 사각형을 감싸는 영역 (모니터 목록 → 가상 데스크톱).
pub fn bounding(rects: impl IntoIterator<Item = IRect>) -> IRect {
    let mut r = IRect { left: i32::MAX, top: i32::MAX, right: i32::MIN, bottom: i32::MIN };
    let mut any = false;
    for m in rects {
        any = true;
        r.left = r.left.min(m.left);
        r.top = r.top.min(m.top);
        r.right = r.right.max(m.right);
        r.bottom = r.bottom.max(m.bottom);
    }
    if any {
        r
    } else {
        IRect::default()
    }
}

/// 프레임 좌표 → 데스크톱 좌표 변환 정보.
#[derive(Clone, Copy, Debug)]
pub struct Mapping {
    /// 보내는 그림의 크기
    pub frame: (u32, u32),
    /// 그 그림에 담긴 화면의 픽셀 수
    pub shown: (u32, u32),
    /// 캡처 중인 모니터 (가상 데스크톱 좌표, 캡처 픽셀 단위)
    pub monitor: IRect,
    /// 전체 가상 데스크톱 (Windows 정규화 좌표용)
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    pub virt: IRect,
}

impl Mapping {
    /// 프레임 좌표 → 가상 데스크톱 좌표 (캡처 픽셀 단위)
    pub fn to_desktop(&self, x: u16, y: u16) -> (i32, i32) {
        // 그림의 한 픽셀이 차지하는 자리의 가운데
        let at = |v: u16, shown: u32, frame: u32, len: i32| {
            let p = (v as i64 * 2 + 1) * shown as i64 / (frame.max(1) as i64 * 2);
            p.clamp(0, len.max(1) as i64 - 1) as i32
        };
        let px = at(x, self.shown.0, self.frame.0, self.monitor.width());
        let py = at(y, self.shown.1, self.frame.1, self.monitor.height());
        (px + self.monitor.left, py + self.monitor.top)
    }

    /// 프레임 좌표 → 0..65535 정규화된 가상 데스크톱 좌표 (Windows SendInput 용)
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    pub fn normalize(&self, x: u16, y: u16) -> (i32, i32) {
        let (px, py) = self.to_desktop(x, y);
        let (px, py) = (px as i64, py as i64);
        let vw = (self.virt.width()).max(2) as i64;
        let vh = (self.virt.height()).max(2) as i64;
        let nx = ((px - self.virt.left as i64) * 65535 + (vw - 1) / 2) / (vw - 1);
        let ny = ((py - self.virt.top as i64) * 65535 + (vh - 1) / 2) / (vh - 1);
        (nx.clamp(0, 65535) as i32, ny.clamp(0, 65535) as i32)
    }
}

/// 확장 키로 넣어도 되는지. 오른쪽 Shift(0x36)와 Num Lock(0x45)은 확장 키로 넣으면 시스템이 무시하는데,
/// 0.6.0 까지의 클라이언트는 이 둘을 확장 키로 보내기도 한다
pub fn really_extended(scancode: u16, extended: bool) -> bool {
    extended && !matches!(scancode, 0x36 | 0x45)
}

/// 포인터가 마지막으로 옮겨 놓은 자리를 벗어났는지 (그 기기 앞의 사람이나 다른 프로그램이 움직임).
/// 좌표를 바꾸면서 생기는 한 픽셀 차이는 넘어간다
pub fn pointer_moved_away(put: (i32, i32), now: (i32, i32)) -> bool {
    (put.0 - now.0).abs() > 1 || (put.1 - now.1).abs() > 1
}

/// 마우스 커서 모양 (RGBA, 가로 우선).
pub struct CursorImage {
    pub width: u32,
    pub height: u32,
    pub hot_x: u32,
    pub hot_y: u32,
    pub rgba: Vec<u8>,
}

#[derive(Debug)]
pub enum CaptureError {
    /// 데스크톱 전환(UAC, 잠금화면), 해상도 변경 등 — 캡처를 다시 만들어야 함.
    AccessLost,
    Other(String),
}

impl std::fmt::Display for CaptureError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CaptureError::AccessLost => write!(f, "화면 접근이 끊김"),
            CaptureError::Other(s) => write!(f, "{s}"),
        }
    }
}

/// 캡처에서 받은 변화.
#[derive(Default)]
pub struct FrameEvent {
    /// 지난번에 가져간 뒤로 화면이 바뀐 횟수 (0 = 그대로)
    pub updates: u32,
    /// (모니터 기준 x, y, 보임 여부)
    pub pointer: Option<(i32, i32, bool)>,
    /// 커서 모양이 바뀌었으면 새 모양
    pub shape: Option<CursorImage>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_single_monitor() {
        let r = IRect { left: 0, top: 0, right: 1920, bottom: 1080 };
        let m = Mapping { frame: (1920, 1080), shown: (1920, 1080), monitor: r, virt: r };
        assert_eq!(m.normalize(0, 0), (0, 0));
        assert_eq!(m.normalize(1919, 1079), (65535, 65535));
        let (x, _) = m.normalize(960, 0);
        assert!((x - 32780).abs() < 30, "{x}");
    }

    #[test]
    fn normalize_second_monitor() {
        let mon = IRect { left: 1920, top: 0, right: 3840, bottom: 1080 };
        let virt = IRect { left: 0, top: 0, right: 3840, bottom: 1080 };
        let m = Mapping { frame: (1920, 1080), shown: (1920, 1080), monitor: mon, virt };
        let (x, _) = m.normalize(0, 0);
        assert!((x - 32776).abs() < 30, "{x}");
    }

    #[test]
    fn to_desktop_scaled() {
        let mon = IRect { left: -1920, top: 0, right: 0, bottom: 1080 };
        let m = Mapping { frame: (960, 540), shown: (1920, 1080), monitor: mon, virt: mon };
        assert_eq!(m.to_desktop(0, 0), (-1919, 1));
        assert_eq!(m.to_desktop(959, 539), (-1, 1079));
        // 그림보다 바깥이면 화면의 끝
        assert_eq!(m.to_desktop(5000, 5000), (-1, 1079));
    }

    #[test]
    fn to_desktop_any_ratio() {
        let mon = IRect { left: 100, top: 0, right: 3124, bottom: 1890 };
        let m = Mapping { frame: (1728, 1080), shown: (3024, 1890), monitor: mon, virt: mon };
        assert_eq!(m.to_desktop(0, 0), (100, 0));
        assert_eq!(m.to_desktop(864, 540), (100 + 1512, 945));
        assert_eq!(m.to_desktop(1727, 1079), (100 + 3023, 1889));
        // 이웃한 픽셀은 늘 다른 자리를 가리킨다
        assert!((1..1728).all(|x| m.to_desktop(x, 0).0 > m.to_desktop(x - 1, 0).0));
    }

    #[test]
    fn right_shift_and_num_lock_are_not_extended() {
        assert!(!really_extended(0x36, true) && !really_extended(0x45, true));
        assert!(really_extended(0x1D, true) && !really_extended(0x1D, false)); // 오른쪽 / 왼쪽 Ctrl
    }

    #[test]
    fn pointer_position_check() {
        assert!(!pointer_moved_away((100, 200), (100, 200)));
        assert!(!pointer_moved_away((100, 200), (101, 199)));
        assert!(pointer_moved_away((100, 200), (102, 200)));
        assert!(pointer_moved_away((-1919, 5), (-1919, 0)));
    }

    #[test]
    fn bounding_box() {
        let a = IRect { left: 0, top: 0, right: 100, bottom: 50 };
        let b = IRect { left: -20, top: 10, right: 30, bottom: 90 };
        assert_eq!(bounding([a, b]), IRect { left: -20, top: 0, right: 100, bottom: 90 });
        assert_eq!(bounding([]), IRect::default());
    }
}
