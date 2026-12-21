//! DXGI 포인터 모양 → RGBA 변환.
//!
//! 반전(XOR) 픽셀(예: 텍스트 I-빔 커서)은 어떤 배경에서도 보이도록
//! 흰색 + 검은 테두리로 바꿔 그린다.

use super::capture::PointerShape;
use crate::types::CursorImage;

const TYPE_MONOCHROME: u32 = 1;
const TYPE_COLOR: u32 = 2;
const TYPE_MASKED_COLOR: u32 = 4;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Px {
    Clear,
    Color(u8, u8, u8, u8),
    Invert,
}

pub fn to_rgba(s: &PointerShape) -> Option<CursorImage> {
    let (w, h) = match s.kind {
        TYPE_MONOCHROME => (s.width as usize, s.height as usize / 2),
        _ => (s.width as usize, s.height as usize),
    };
    if w == 0 || h == 0 || w > 512 || h > 512 {
        return None;
    }
    let pitch = s.pitch as usize;
    // 한 줄에 필요한 바이트보다 짧으면 잘못된 정보다
    if pitch < if s.kind == TYPE_MONOCHROME { w.div_ceil(8) } else { w * 4 } {
        return None;
    }
    let mut px = vec![Px::Clear; w * h];
    match s.kind {
        TYPE_MONOCHROME => {
            if s.data.len() < pitch * h * 2 {
                return None;
            }
            for y in 0..h {
                for x in 0..w {
                    let bit = 7 - (x % 8);
                    let and = (s.data[y * pitch + x / 8] >> bit) & 1;
                    let xor = (s.data[(y + h) * pitch + x / 8] >> bit) & 1;
                    px[y * w + x] = match (and, xor) {
                        (0, 0) => Px::Color(0, 0, 0, 255),
                        (0, 1) => Px::Color(255, 255, 255, 255),
                        (1, 0) => Px::Clear,
                        _ => Px::Invert,
                    };
                }
            }
        }
        TYPE_COLOR | TYPE_MASKED_COLOR => {
            if s.data.len() < pitch * h {
                return None;
            }
            for y in 0..h {
                for x in 0..w {
                    let i = y * pitch + x * 4;
                    let (b, g, r, a) = (s.data[i], s.data[i + 1], s.data[i + 2], s.data[i + 3]);
                    px[y * w + x] = if s.kind == TYPE_COLOR {
                        if a == 0 {
                            Px::Clear
                        } else {
                            Px::Color(r, g, b, a)
                        }
                    } else if a == 0 {
                        Px::Color(r, g, b, 255)
                    } else if r == 0 && g == 0 && b == 0 {
                        Px::Clear
                    } else {
                        Px::Invert
                    };
                }
            }
        }
        _ => return None,
    }

    let mut rgba = vec![0u8; w * h * 4];
    for y in 0..h {
        for x in 0..w {
            let o = (y * w + x) * 4;
            match px[y * w + x] {
                Px::Color(r, g, b, a) => rgba[o..o + 4].copy_from_slice(&[r, g, b, a]),
                Px::Invert => rgba[o..o + 4].copy_from_slice(&[255, 255, 255, 255]),
                Px::Clear => {
                    // 반전 픽셀 주변 1px 을 검은 테두리로
                    let near_invert = (y.saturating_sub(1)..(y + 2).min(h))
                        .any(|ny| (x.saturating_sub(1)..(x + 2).min(w)).any(|nx| px[ny * w + nx] == Px::Invert));
                    if near_invert {
                        rgba[o..o + 4].copy_from_slice(&[0, 0, 0, 255]);
                    }
                }
            }
        }
    }
    Some(CursorImage {
        width: w as u32,
        height: h as u32,
        hot_x: s.hot_x.min(w as u32 - 1),
        hot_y: s.hot_y.min(h as u32 - 1),
        rgba,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn monochrome_ibeam_gets_outline() {
        // 8x2 흑백 커서: 첫 줄 가운데 한 픽셀 반전
        let pitch = 1;
        let mut data = vec![0xFFu8; 2 * pitch]; // AND: 모두 1 (투명)
        data.extend_from_slice(&[0b0001_0000, 0]); // XOR
        let s = PointerShape { kind: TYPE_MONOCHROME, width: 8, height: 4, pitch: 1, hot_x: 0, hot_y: 0, data };
        let img = to_rgba(&s).unwrap();
        assert_eq!((img.width, img.height), (8, 2));
        let at = |x: usize, y: usize| &img.rgba[(y * 8 + x) * 4..(y * 8 + x) * 4 + 4];
        assert_eq!(at(3, 0), &[255, 255, 255, 255]);
        assert_eq!(at(2, 0), &[0, 0, 0, 255]);
        assert_eq!(at(0, 0)[3], 0);
    }

    #[test]
    fn wrong_sizes_are_refused() {
        let shape = |kind, width, height, pitch, len| PointerShape {
            kind,
            width,
            height,
            pitch,
            hot_x: 0,
            hot_y: 0,
            data: vec![0; len],
        };
        assert!(to_rgba(&shape(TYPE_COLOR, 32, 32, 128, 128 * 32)).is_some());
        assert!(to_rgba(&shape(TYPE_COLOR, 32, 32, 64, 128 * 32)).is_none()); // 줄 길이가 폭보다 짧다
        assert!(to_rgba(&shape(TYPE_COLOR, 32, 32, 128, 100)).is_none()); // 내용이 모자란다
        assert!(to_rgba(&shape(TYPE_MONOCHROME, 32, 64, 4, 4 * 64)).is_some());
        assert!(to_rgba(&shape(TYPE_MONOCHROME, 33, 64, 4, 4 * 64)).is_none());
        assert!(to_rgba(&shape(TYPE_COLOR, 0, 32, 128, 128)).is_none());
    }
}
