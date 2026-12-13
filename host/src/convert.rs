//! BGRA → I420(YUV 4:2:0) 변환 (BT.709, 제한 범위). 선택적으로 1/2 축소.
//!
//! 변경된 영역만 변환해 기존 I420 버퍼에 덮어쓰므로, 터미널 타이핑처럼
//! 작은 변화는 거의 비용이 들지 않는다. 큰 영역은 여러 스레드로 나눠 처리한다.

pub struct I420 {
    pub width: usize,
    pub height: usize,
    pub y: Vec<u8>,
    pub u: Vec<u8>,
    pub v: Vec<u8>,
}

impl I420 {
    pub fn new(width: usize, height: usize) -> Self {
        assert!(width % 2 == 0 && height % 2 == 0);
        I420 {
            width,
            height,
            y: vec![16; width * height],
            u: vec![128; width * height / 4],
            v: vec![128; width * height / 4],
        }
    }
}

/// 목적지(I420) 좌표계의 사각형. 모든 값은 짝수.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x0: usize,
    pub y0: usize,
    pub x1: usize,
    pub y1: usize,
}

impl Rect {
    pub fn area(&self) -> usize {
        (self.x1 - self.x0) * (self.y1 - self.y0)
    }

    /// 원본 좌표의 사각형을 축소 배율 `scale` 로 나누고 짝수 경계로 넓혀 목적지 사각형으로.
    pub fn from_source(l: i32, t: i32, r: i32, b: i32, scale: usize, dst_w: usize, dst_h: usize) -> Option<Rect> {
        let s = scale as i32;
        let x0 = (l.max(0) / s) as usize & !1;
        let y0 = (t.max(0) / s) as usize & !1;
        let x1 = (((r.max(0) + s - 1) / s) as usize + 1) & !1;
        let y1 = (((b.max(0) + s - 1) / s) as usize + 1) & !1;
        let x1 = x1.min(dst_w);
        let y1 = y1.min(dst_h);
        if x1 <= x0 || y1 <= y0 {
            None
        } else {
            Some(Rect { x0, y0, x1, y1 })
        }
    }
}

#[inline(always)]
fn luma(r: u32, g: u32, b: u32) -> u8 {
    // BT.709 제한 범위: Y = 16 + (0.2126R + 0.7152G + 0.0722B) * 219/255
    (((47 * r + 157 * g + 16 * b + 128) >> 8) + 16) as u8
}

/// r4/g4/b4: 4픽셀 합계
#[inline(always)]
fn chroma(r4: i32, g4: i32, b4: i32) -> (u8, u8) {
    let u = ((-26 * r4 - 86 * g4 + 112 * b4 + 512) >> 10) + 128;
    let v = ((112 * r4 - 102 * g4 - 10 * b4 + 512) >> 10) + 128;
    (u.clamp(0, 255) as u8, v.clamp(0, 255) as u8)
}

/// 한 띠(band)를 변환. `ys` 는 by0 행부터, `us`/`vs` 는 by0/2 행부터 시작하는 슬라이스.
#[allow(clippy::too_many_arguments)]
fn convert_band(
    src: &[u8],
    pitch: usize,
    scale: usize,
    w: usize,
    ys: &mut [u8],
    us: &mut [u8],
    vs: &mut [u8],
    x0: usize,
    x1: usize,
    by0: usize,
    by1: usize,
) {
    let cw = w / 2;
    let mut y = by0;
    while y < by1 {
        let local = y - by0;
        let (row0, rest) = ys[local * w..].split_at_mut(w);
        let row1 = &mut rest[..w];
        let urow = &mut us[(local / 2) * cw..(local / 2) * cw + cw];
        let vrow = &mut vs[(local / 2) * cw..(local / 2) * cw + cw];
        if scale == 1 {
            let s0 = &src[y * pitch..];
            let s1 = &src[(y + 1) * pitch..];
            let mut x = x0;
            while x < x1 {
                let i = x * 4;
                let (b00, g00, r00) = (s0[i] as u32, s0[i + 1] as u32, s0[i + 2] as u32);
                let (b01, g01, r01) = (s0[i + 4] as u32, s0[i + 5] as u32, s0[i + 6] as u32);
                let (b10, g10, r10) = (s1[i] as u32, s1[i + 1] as u32, s1[i + 2] as u32);
                let (b11, g11, r11) = (s1[i + 4] as u32, s1[i + 5] as u32, s1[i + 6] as u32);
                row0[x] = luma(r00, g00, b00);
                row0[x + 1] = luma(r01, g01, b01);
                row1[x] = luma(r10, g10, b10);
                row1[x + 1] = luma(r11, g11, b11);
                let (u, v) = chroma(
                    (r00 + r01 + r10 + r11) as i32,
                    (g00 + g01 + g10 + g11) as i32,
                    (b00 + b01 + b10 + b11) as i32,
                );
                urow[x / 2] = u;
                vrow[x / 2] = v;
                x += 2;
            }
        } else {
            // 1/2 축소: 목적지 2x2 블록 = 원본 4x4 픽셀
            let sy = y * 2;
            let rows = [&src[sy * pitch..], &src[(sy + 1) * pitch..], &src[(sy + 2) * pitch..], &src[(sy + 3) * pitch..]];
            let mut x = x0;
            while x < x1 {
                let sx = x * 2 * 4;
                let mut cr = 0i32;
                let mut cg = 0i32;
                let mut cb = 0i32;
                for (dy, out) in [(0usize, &mut *row0), (2usize, &mut *row1)] {
                    for dx in 0..2usize {
                        let mut r = 0u32;
                        let mut g = 0u32;
                        let mut b = 0u32;
                        for ry in 0..2 {
                            let row = rows[dy + ry];
                            for rx in 0..2 {
                                let i = sx + (dx * 2 + rx) * 4;
                                b += row[i] as u32;
                                g += row[i + 1] as u32;
                                r += row[i + 2] as u32;
                            }
                        }
                        out[x + dx] = luma((r + 2) >> 2, (g + 2) >> 2, (b + 2) >> 2);
                        cr += r as i32;
                        cg += g as i32;
                        cb += b as i32;
                    }
                }
                let (u, v) = chroma((cr + 2) >> 2, (cg + 2) >> 2, (cb + 2) >> 2);
                urow[x / 2] = u;
                vrow[x / 2] = v;
                x += 2;
            }
        }
        y += 2;
    }
}

/// `rect` 영역을 변환한다. 큰 영역은 여러 스레드로 분할.
pub fn convert_rect(src: &[u8], pitch: usize, scale: usize, dst: &mut I420, rect: Rect) {
    let w = dst.width;
    let threads = if rect.area() >= 300_000 {
        std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).clamp(1, 8)
    } else {
        1
    };
    let rows = rect.y1 - rect.y0;
    let band = (rows.div_ceil(threads) + 1) & !1;

    let ys = &mut dst.y[rect.y0 * w..rect.y1 * w];
    let us = &mut dst.u[(rect.y0 / 2) * (w / 2)..(rect.y1 / 2) * (w / 2)];
    let vs = &mut dst.v[(rect.y0 / 2) * (w / 2)..(rect.y1 / 2) * (w / 2)];

    if threads == 1 {
        convert_band(src, pitch, scale, w, ys, us, vs, rect.x0, rect.x1, rect.y0, rect.y1);
        return;
    }
    std::thread::scope(|s| {
        let mut ys = ys;
        let mut us = us;
        let mut vs = vs;
        let mut by0 = rect.y0;
        while by0 < rect.y1 {
            let by1 = (by0 + band).min(rect.y1);
            let h = by1 - by0;
            let (yb, yr) = std::mem::take(&mut ys).split_at_mut(h * w);
            let (ub, ur) = std::mem::take(&mut us).split_at_mut(h / 2 * (w / 2));
            let (vb, vr) = std::mem::take(&mut vs).split_at_mut(h / 2 * (w / 2));
            ys = yr;
            us = ur;
            vs = vr;
            let (x0, x1) = (rect.x0, rect.x1);
            s.spawn(move || convert_band(src, pitch, scale, w, yb, ub, vb, x0, x1, by0, by1));
            by0 = by1;
        }
    });
}

/// 겹치거나 인접한 사각형을 합쳐 개수를 줄인다 (간단한 O(n²) 병합).
pub fn merge_rects(mut rects: Vec<Rect>) -> Vec<Rect> {
    let mut merged = true;
    while merged {
        merged = false;
        let mut i = 0;
        while i < rects.len() {
            let mut j = i + 1;
            while j < rects.len() {
                let a = rects[i];
                let b = rects[j];
                let overlap = a.x0 <= b.x1 && b.x0 <= a.x1 && a.y0 <= b.y1 && b.y0 <= a.y1;
                if overlap {
                    let u = Rect { x0: a.x0.min(b.x0), y0: a.y0.min(b.y0), x1: a.x1.max(b.x1), y1: a.y1.max(b.y1) };
                    // 합친 면적이 너무 커지지 않을 때만 (대각선 두 점 같은 경우 방지)
                    if u.area() <= (a.area() + b.area()) * 2 {
                        rects[i] = u;
                        rects.swap_remove(j);
                        merged = true;
                        continue;
                    }
                }
                j += 1;
            }
            i += 1;
        }
    }
    rects
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(w: usize, h: usize, bgra: [u8; 4]) -> Vec<u8> {
        bgra.iter().copied().cycle().take(w * h * 4).collect()
    }

    #[test]
    fn white_and_black() {
        let (w, h) = (64, 32);
        let mut dst = I420::new(w, h);
        let src = solid(w, h, [255, 255, 255, 255]);
        convert_rect(&src, w * 4, 1, &mut dst, Rect { x0: 0, y0: 0, x1: w, y1: h });
        assert!(dst.y.iter().all(|&v| v == 235));
        assert!(dst.u.iter().all(|&v| v == 128));
        assert!(dst.v.iter().all(|&v| v == 128));
        let src = solid(w, h, [0, 0, 0, 255]);
        convert_rect(&src, w * 4, 1, &mut dst, Rect { x0: 0, y0: 0, x1: w, y1: h });
        assert!(dst.y.iter().all(|&v| v == 16));
    }

    #[test]
    fn red_bt709() {
        let (w, h) = (4, 4);
        let mut dst = I420::new(w, h);
        let src = solid(w, h, [0, 0, 255, 255]);
        convert_rect(&src, w * 4, 1, &mut dst, Rect { x0: 0, y0: 0, x1: w, y1: h });
        // BT.709 limited red ≈ (63, 102, 240)
        assert!((dst.y[0] as i32 - 63).abs() <= 1, "y={}", dst.y[0]);
        assert!((dst.u[0] as i32 - 102).abs() <= 1, "u={}", dst.u[0]);
        assert!((dst.v[0] as i32 - 240).abs() <= 1, "v={}", dst.v[0]);
    }

    #[test]
    fn threaded_matches_single() {
        let (w, h) = (1280, 720);
        let src: Vec<u8> = (0..w * h * 4).map(|i| ((i * 31) ^ (i >> 7)) as u8).collect();
        let mut a = I420::new(w, h);
        let mut b = I420::new(w, h);
        convert_rect(&src, w * 4, 1, &mut a, Rect { x0: 0, y0: 0, x1: w, y1: h });
        for band in (0..h).step_by(16) {
            convert_rect(&src, w * 4, 1, &mut b, Rect { x0: 0, y0: band, x1: w, y1: band + 16 });
        }
        assert!(a.y == b.y && a.u == b.u && a.v == b.v);
    }

    #[test]
    fn half_scale() {
        let (w, h) = (16, 8);
        let mut dst = I420::new(w / 2, h / 2);
        let src = solid(w, h, [255, 255, 255, 255]);
        convert_rect(&src, w * 4, 2, &mut dst, Rect { x0: 0, y0: 0, x1: w / 2, y1: h / 2 });
        assert!(dst.y.iter().all(|&v| v == 235));
    }

    #[test]
    fn rect_from_source() {
        let r = Rect::from_source(3, 5, 10, 11, 1, 100, 100).unwrap();
        assert_eq!(r, Rect { x0: 2, y0: 4, x1: 10, y1: 12 });
        let r = Rect::from_source(3, 5, 10, 11, 2, 100, 100).unwrap();
        assert_eq!(r, Rect { x0: 0, y0: 2, x1: 6, y1: 6 });
        assert!(Rect::from_source(0, 0, 0, 0, 1, 100, 100).is_none());
    }

    #[test]
    fn merge() {
        let r = merge_rects(vec![
            Rect { x0: 0, y0: 0, x1: 10, y1: 10 },
            Rect { x0: 8, y0: 0, x1: 20, y1: 10 },
            Rect { x0: 100, y0: 100, x1: 110, y1: 110 },
        ]);
        assert_eq!(r.len(), 2);
    }
}
