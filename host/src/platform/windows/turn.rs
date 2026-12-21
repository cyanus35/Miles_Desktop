//! 세로로 돌려 쓰는 모니터.
//!
//! 윈도우는 이런 모니터의 화면을 돌리기 전 방향(패널 방향)으로 준다. 그래서 바뀐 영역의 좌표와 그림을
//! 사용자가 보는 방향으로 바꾼다. 아래에서 `sw`×`sh` 는 받은 그림의 크기다.

use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_MODE_ROTATION, DXGI_MODE_ROTATION_ROTATE180, DXGI_MODE_ROTATION_ROTATE270, DXGI_MODE_ROTATION_ROTATE90,
};

use crate::types::IRect;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Turn {
    None,
    /// 받은 그림을 시계 방향으로 90도 돌려야 바로 보인다
    Right,
    Half,
    Left,
}

impl Turn {
    pub fn new(r: DXGI_MODE_ROTATION) -> Turn {
        match r {
            DXGI_MODE_ROTATION_ROTATE90 => Turn::Right,
            DXGI_MODE_ROTATION_ROTATE180 => Turn::Half,
            DXGI_MODE_ROTATION_ROTATE270 => Turn::Left,
            _ => Turn::None,
        }
    }

    /// 보이는 크기
    pub fn size(self, sw: u32, sh: u32) -> (u32, u32) {
        match self {
            Turn::Right | Turn::Left => (sh, sw),
            _ => (sw, sh),
        }
    }

    /// 받은 그림의 영역 → 보이는 방향의 영역
    pub fn to_shown(self, r: IRect, sw: u32, sh: u32) -> IRect {
        let (w, h) = (sw as i32, sh as i32);
        match self {
            Turn::None => r,
            Turn::Right => IRect { left: h - r.bottom, top: r.left, right: h - r.top, bottom: r.right },
            Turn::Half => IRect { left: w - r.right, top: h - r.bottom, right: w - r.left, bottom: h - r.top },
            Turn::Left => IRect { left: r.top, top: w - r.right, right: r.bottom, bottom: w - r.left },
        }
    }

    /// 보이는 방향의 영역 → 받은 그림의 영역
    pub fn to_source(self, r: IRect, sw: u32, sh: u32) -> IRect {
        let (w, h) = (sw as i32, sh as i32);
        match self {
            Turn::None => r,
            Turn::Right => IRect { left: r.top, top: h - r.right, right: r.bottom, bottom: h - r.left },
            Turn::Half => IRect { left: w - r.right, top: h - r.bottom, right: w - r.left, bottom: h - r.top },
            Turn::Left => IRect { left: w - r.bottom, top: r.left, right: w - r.top, bottom: r.right },
        }
    }

    /// 보이는 방향의 영역 `r` 을 `src` 에서 찾아 `dst` 에 채운다. `dst` 는 보이는 크기의 BGRA 그림 (줄 사이 빈칸 없음)
    pub fn copy(self, src: &[u8], pitch: usize, sw: u32, sh: u32, dst: &mut [u8], r: IRect) {
        /// 원본을 세로로 읽으면 느리므로 작은 네모로 나눠 옮긴다
        const TILE: usize = 32;
        let (w, h) = (sw as usize, sh as usize);
        let dw = self.size(sw, sh).0 as usize;
        let (x0, y0, x1, y1) = (r.left as usize, r.top as usize, r.right as usize, r.bottom as usize);
        for ty in (y0..y1).step_by(TILE) {
            for tx in (x0..x1).step_by(TILE) {
                for y in ty..(ty + TILE).min(y1) {
                    let n = TILE.min(x1 - tx);
                    let out = &mut dst[(y * dw + tx) * 4..][..n * 4];
                    for (i, p) in out.chunks_exact_mut(4).enumerate() {
                        let x = tx + i;
                        let (sx, sy) = match self {
                            Turn::None => (x, y),
                            Turn::Right => (y, h - 1 - x),
                            Turn::Half => (w - 1 - x, h - 1 - y),
                            Turn::Left => (w - 1 - y, x),
                        };
                        p.copy_from_slice(&src[sy * pitch + sx * 4..][..4]);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [Turn; 4] = [Turn::None, Turn::Right, Turn::Half, Turn::Left];

    /// 받은 그림: 3x2, 픽셀 값은 1~6
    ///   1 2 3
    ///   4 5 6
    fn small() -> Vec<u8> {
        (1..=6u8).flat_map(|v| [v; 4]).collect()
    }

    fn turned(t: Turn) -> Vec<u8> {
        let mut out = vec![0; 24];
        let (w, h) = t.size(3, 2);
        t.copy(&small(), 12, 3, 2, &mut out, IRect { left: 0, top: 0, right: w as i32, bottom: h as i32 });
        out.chunks(4).map(|p| p[0]).collect()
    }

    #[test]
    fn pictures_are_turned_the_right_way() {
        assert_eq!(turned(Turn::None), [1, 2, 3, 4, 5, 6]);
        // 시계 방향 90도 (폭 2, 높이 3)
        assert_eq!(turned(Turn::Right), [4, 1, 5, 2, 6, 3]);
        assert_eq!(turned(Turn::Half), [6, 5, 4, 3, 2, 1]);
        assert_eq!(turned(Turn::Left), [3, 6, 2, 5, 1, 4]);
    }

    #[test]
    fn areas_go_there_and_back() {
        let r = IRect { left: 100, top: 20, right: 300, bottom: 50 };
        for t in ALL {
            let s = t.to_shown(r, 1920, 1080);
            let (w, h) = t.size(1920, 1080);
            assert!(s.left >= 0 && s.top >= 0 && s.right <= w as i32 && s.bottom <= h as i32, "{t:?} {s:?}");
            assert_eq!(s.width() * s.height(), r.width() * r.height());
            assert_eq!(t.to_source(s, 1920, 1080), r, "{t:?}");
        }
        // 마이크로소프트 예제(DesktopDuplication)의 식과 같은지: 90도면 왼쪽 위가 오른쪽 위로 간다
        assert_eq!(
            Turn::Right.to_shown(IRect { left: 0, top: 0, right: 10, bottom: 5 }, 1920, 1080),
            IRect { left: 1075, top: 0, right: 1080, bottom: 10 }
        );
    }

    #[test]
    fn a_changed_area_is_copied_to_its_place() {
        let (sw, sh) = (200u32, 120u32);
        let pitch = sw as usize * 4 + 16;
        let src: Vec<u8> = (0..pitch * sh as usize).map(|i| (i * 7 ^ i >> 5) as u8).collect();
        for t in ALL {
            let (w, h) = t.size(sw, sh);
            let mut whole = vec![0u8; (w * h * 4) as usize];
            t.copy(&src, pitch, sw, sh, &mut whole, IRect { left: 0, top: 0, right: w as i32, bottom: h as i32 });
            // 받은 그림의 한 부분만 바뀐 경우: 보이는 자리의 픽셀이 전체를 옮긴 것과 같다
            let r = t.to_shown(IRect { left: 40, top: 10, right: 110, bottom: 84 }, sw, sh);
            let mut part = vec![0u8; whole.len()];
            t.copy(&src, pitch, sw, sh, &mut part, r);
            for y in 0..h as i32 {
                for x in 0..w as i32 {
                    let i = ((y * w as i32 + x) * 4) as usize;
                    let inside = x >= r.left && x < r.right && y >= r.top && y < r.bottom;
                    let want = if inside { &whole[i..i + 4] } else { &[0u8; 4][..] };
                    assert_eq!(&part[i..i + 4], want, "{t:?} ({x},{y})");
                }
            }
        }
    }
}
