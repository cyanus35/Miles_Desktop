//! BGRA → I420(YUV 4:2:0) 변환 (BT.709, 제한 범위). 선택적으로 1/2 축소.
//!
//! 변경된 영역만 변환해 기존 I420 버퍼에 덮어쓰므로, 터미널 타이핑처럼
//! 작은 변화는 거의 비용이 들지 않는다. 한 번에 많은 픽셀을 계산하는 명령(AVX2)이 있으면 그것을 쓴다.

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

/// 한 줄의 밝기(Y). BT.709 제한 범위: Y = 16 + (0.2126R + 0.7152G + 0.0722B) * 219/255
#[inline(always)]
fn luma_row(src: &[u8], dst: &mut [u8]) {
    for (d, p) in dst.iter_mut().zip(src.chunks_exact(4)) {
        let (b, g, r) = (p[0] as u16, p[1] as u16, p[2] as u16);
        *d = ((47 * r + 157 * g + 16 * b + 128) >> 8) as u8 + 16;
    }
}

/// 두 줄의 색(U, V). 2x2 픽셀마다 하나씩
#[inline(always)]
fn chroma_row(s0: &[u8], s1: &[u8], us: &mut [u8], vs: &mut [u8]) {
    for (((u, v), a), b) in us.iter_mut().zip(vs.iter_mut()).zip(s0.chunks_exact(8)).zip(s1.chunks_exact(8)) {
        let sum = |i: usize| a[i] as i32 + a[i + 4] as i32 + b[i] as i32 + b[i + 4] as i32;
        let (b4, g4, r4) = (sum(0), sum(1), sum(2));
        *u = (((-26 * r4 - 86 * g4 + 112 * b4 + 512) >> 10) + 128) as u8;
        *v = (((112 * r4 - 102 * g4 - 10 * b4 + 512) >> 10) + 128) as u8;
    }
}

/// 두 줄을 가로세로 1/2 로 줄여 한 줄로 (2x2 픽셀 평균)
#[inline(always)]
fn halve_row(s0: &[u8], s1: &[u8], dst: &mut [u8]) {
    for ((d, a), b) in dst.chunks_exact_mut(4).zip(s0.chunks_exact(8)).zip(s1.chunks_exact(8)) {
        for c in 0..4 {
            d[c] = ((a[c] as u16 + a[c + 4] as u16 + b[c] as u16 + b[c + 4] as u16 + 2) >> 2) as u8;
        }
    }
}

/// 위 계산을 한 번에 32픽셀씩 하는 AVX2 구현 (결과는 똑같다). 처리한 픽셀 수를 돌려주며 나머지는 부르는 쪽이 한다.
#[cfg(target_arch = "x86_64")]
mod avx2 {
    use core::arch::x86_64::*;

    #[target_feature(enable = "avx2")]
    pub unsafe fn two_rows(s0: &[u8], s1: &[u8], y0: &mut [u8], y1: &mut [u8], u: &mut [u8], v: &mut [u8]) -> usize {
        let n = y0.len() / 32 * 32;
        assert!(s0.len() >= n * 4 && s1.len() >= n * 4 && y1.len() >= n && u.len() >= n / 2 && v.len() >= n / 2);
        // 16비트 값 두 개(B·R 또는 G)에 곱할 계수
        let pair = |lo: i16, hi: i16| _mm256_set1_epi32(((hi as u16 as i32) << 16) | lo as u16 as i32);
        let (y_br, y_g) = (pair(16, 47), pair(157, 0));
        let (u_br, u_g) = (pair(112, -26), pair(-86, 0));
        let (v_br, v_g) = (pair(-10, 112), pair(-102, 0));
        let (r8, r10) = (_mm256_set1_epi32(128), _mm256_set1_epi32(512));
        let low = _mm256_set1_epi16(0xFF);
        // pack 명령은 128비트 단위로 섞이므로 원래 순서로 되돌린다
        let order = _mm256_setr_epi32(0, 4, 1, 5, 2, 6, 3, 7);
        let mut x = 0;
        while x < n {
            let zero = _mm256_setzero_si256();
            let (mut ya, mut yb, mut tu, mut tv) = ([zero; 4], [zero; 4], [zero; 4], [zero; 4]);
            for k in 0..4 {
                let a = _mm256_loadu_si256(s0.as_ptr().add((x + k * 8) * 4).cast());
                let b = _mm256_loadu_si256(s1.as_ptr().add((x + k * 8) * 4).cast());
                let (a_br, a_g) = (_mm256_and_si256(a, low), _mm256_srli_epi16(a, 8));
                let (b_br, b_g) = (_mm256_and_si256(b, low), _mm256_srli_epi16(b, 8));
                let weigh = |br, g, c_br, c_g| _mm256_add_epi32(_mm256_madd_epi16(br, c_br), _mm256_madd_epi16(g, c_g));
                ya[k] = _mm256_srli_epi32(_mm256_add_epi32(weigh(a_br, a_g, y_br, y_g), r8), 8);
                yb[k] = _mm256_srli_epi32(_mm256_add_epi32(weigh(b_br, b_g, y_br, y_g), r8), 8);
                let (br, g) = (_mm256_add_epi16(a_br, b_br), _mm256_add_epi16(a_g, b_g));
                tu[k] = weigh(br, g, u_br, u_g);
                tv[k] = weigh(br, g, v_br, v_g);
            }
            let pack_y = |t: [__m256i; 4]| {
                let p = _mm256_packus_epi16(_mm256_packs_epi32(t[0], t[1]), _mm256_packs_epi32(t[2], t[3]));
                _mm256_add_epi8(_mm256_permutevar8x32_epi32(p, order), _mm256_set1_epi8(16))
            };
            _mm256_storeu_si256(y0.as_mut_ptr().add(x).cast(), pack_y(ya));
            _mm256_storeu_si256(y1.as_mut_ptr().add(x).cast(), pack_y(yb));
            let pack_c = |t: [__m256i; 4]| {
                let sum = |a, b| _mm256_srai_epi32(_mm256_add_epi32(_mm256_hadd_epi32(a, b), r10), 10);
                let p = _mm256_packs_epi32(sum(t[0], t[1]), sum(t[2], t[3]));
                _mm256_add_epi16(_mm256_permutevar8x32_epi32(p, order), _mm256_set1_epi16(128))
            };
            let c = _mm256_permute4x64_epi64(_mm256_packus_epi16(pack_c(tu), pack_c(tv)), 0b11_01_10_00);
            _mm_storeu_si128(u.as_mut_ptr().add(x / 2).cast(), _mm256_castsi256_si128(c));
            _mm_storeu_si128(v.as_mut_ptr().add(x / 2).cast(), _mm256_extracti128_si256(c, 1));
            x += 32;
        }
        n
    }

    #[target_feature(enable = "avx2")]
    pub unsafe fn halve_row(s0: &[u8], s1: &[u8], dst: &mut [u8]) -> usize {
        let n = dst.len() / 32 * 8;
        assert!(s0.len() >= n * 8 && s1.len() >= n * 8);
        // 옆 픽셀의 같은 색끼리 나란히 놓고 더한다
        let pair = _mm256_broadcastsi128_si256(_mm_setr_epi8(0, 4, 1, 5, 2, 6, 3, 7, 8, 12, 9, 13, 10, 14, 11, 15));
        let (one, two) = (_mm256_set1_epi8(1), _mm256_set1_epi16(2));
        let mut x = 0;
        while x < n {
            let row = |s: &[u8], k: usize| {
                let p = _mm256_loadu_si256(s.as_ptr().add((x * 2 + k) * 4).cast());
                _mm256_maddubs_epi16(_mm256_shuffle_epi8(p, pair), one)
            };
            let mean = |k| _mm256_srli_epi16(_mm256_add_epi16(_mm256_add_epi16(row(s0, k), row(s1, k)), two), 2);
            let p = _mm256_permute4x64_epi64(_mm256_packus_epi16(mean(0), mean(8)), 0b11_01_10_00);
            _mm256_storeu_si256(dst.as_mut_ptr().add(x * 4).cast(), p);
            x += 8;
        }
        n
    }
}

/// 한 번에 많은 픽셀을 계산하는 명령(AVX2)을 이 CPU 에서 쓸 수 있는지
fn has_avx2() -> bool {
    #[cfg(target_arch = "x86_64")]
    return is_x86_feature_detected!("avx2");
    #[cfg(not(target_arch = "x86_64"))]
    false
}

/// 원본 두 줄 → Y 두 줄과 U·V 한 줄. `fast` = AVX2 를 쓸 수 있음
fn two_rows(fast: bool, s0: &[u8], s1: &[u8], y0: &mut [u8], y1: &mut [u8], u: &mut [u8], v: &mut [u8]) {
    let n = match fast {
        #[cfg(target_arch = "x86_64")]
        true => unsafe { avx2::two_rows(s0, s1, y0, y1, u, v) },
        _ => 0,
    };
    luma_row(&s0[n * 4..], &mut y0[n..]);
    luma_row(&s1[n * 4..], &mut y1[n..]);
    chroma_row(&s0[n * 4..], &s1[n * 4..], &mut u[n / 2..], &mut v[n / 2..]);
}

/// 원본 두 줄 → 1/2 로 줄인 한 줄. `fast` = AVX2 를 쓸 수 있음
fn halve(fast: bool, s0: &[u8], s1: &[u8], dst: &mut [u8]) {
    let n = match fast {
        #[cfg(target_arch = "x86_64")]
        true => unsafe { avx2::halve_row(s0, s1, dst) },
        _ => 0,
    };
    halve_row(&s0[n * 8..], &s1[n * 8..], &mut dst[n * 4..]);
}

/// 한 띠(band)를 변환. `ys` 는 by0 행부터, `us`/`vs` 는 by0/2 행부터 시작하는 슬라이스.
#[allow(clippy::too_many_arguments)]
fn convert_band(
    fast: bool,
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
    let n = x1 - x0;
    let row = |y: usize| &src[y * pitch + x0 * scale * 4..][..n * scale * 4];
    let mut half = vec![0u8; if scale == 1 { 0 } else { n * 4 * 2 }];
    for y in (by0..by1).step_by(2) {
        let local = y - by0;
        let (y0, y1) = ys[local * w..(local + 2) * w].split_at_mut(w);
        let (y0, y1) = (&mut y0[x0..x1], &mut y1[x0..x1]);
        let c = local / 2 * cw + x0 / 2;
        let (u, v) = (&mut us[c..c + n / 2], &mut vs[c..c + n / 2]);
        if scale == 1 {
            two_rows(fast, row(y), row(y + 1), y0, y1, u, v);
        } else {
            // 1/2 축소: 목적지 두 줄 = 원본 네 줄
            let (h0, h1) = half.split_at_mut(n * 4);
            halve(fast, row(y * 2), row(y * 2 + 1), h0);
            halve(fast, row(y * 2 + 2), row(y * 2 + 3), h1);
            two_rows(fast, h0, h1, y0, y1, u, v);
        }
    }
}

/// `rect` 영역을 변환한다.
pub fn convert_rect(src: &[u8], pitch: usize, scale: usize, dst: &mut I420, rect: Rect) {
    convert_with(has_avx2(), src, pitch, scale, dst, rect);
}

fn convert_with(fast: bool, src: &[u8], pitch: usize, scale: usize, dst: &mut I420, rect: Rect) {
    let w = dst.width;
    // AVX2 로는 전체 화면도 1ms 안팎이라, 스레드를 나누면 만들고 깨우는 비용이 더 크다.
    // 없는 CPU 에서만 큰 영역을 나눠 처리한다
    let threads = if !fast && rect.area() * scale * scale >= 1_000_000 {
        std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).clamp(1, 4)
    } else {
        1
    };
    let rows = rect.y1 - rect.y0;
    let band = (rows.div_ceil(threads) + 1) & !1;

    let ys = &mut dst.y[rect.y0 * w..rect.y1 * w];
    let us = &mut dst.u[(rect.y0 / 2) * (w / 2)..(rect.y1 / 2) * (w / 2)];
    let vs = &mut dst.v[(rect.y0 / 2) * (w / 2)..(rect.y1 / 2) * (w / 2)];

    if threads == 1 {
        convert_band(fast, src, pitch, scale, w, ys, us, vs, rect.x0, rect.x1, rect.y0, rect.y1);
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
            s.spawn(move || convert_band(fast, src, pitch, scale, w, yb, ub, vb, x0, x1, by0, by1));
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

    /// 아무 규칙이 없는 그림 (모든 값이 고르게 나온다)
    fn noise(len: usize) -> Vec<u8> {
        let mut r = 1u32;
        (0..len)
            .map(|_| {
                r ^= r << 13;
                r ^= r >> 17;
                r ^= r << 5;
                r as u8
            })
            .collect()
    }

    /// 한 픽셀씩 식 그대로 계산한 값 (축소 배율 1)
    fn plain(src: &[u8], pitch: usize, dst: &mut I420, rect: Rect) {
        let w = dst.width;
        for y in rect.y0..rect.y1 {
            for x in rect.x0..rect.x1 {
                let p = |x: usize, y: usize, c: usize| src[y * pitch + x * 4 + c] as i32;
                let (b, g, r) = (p(x, y, 0), p(x, y, 1), p(x, y, 2));
                dst.y[y * w + x] = (((47 * r + 157 * g + 16 * b + 128) >> 8) + 16) as u8;
                if x % 2 == 0 && y % 2 == 0 {
                    let sum = |c| p(x, y, c) + p(x + 1, y, c) + p(x, y + 1, c) + p(x + 1, y + 1, c);
                    let (b, g, r) = (sum(0), sum(1), sum(2));
                    let i = y / 2 * (w / 2) + x / 2;
                    dst.u[i] = (((-26 * r - 86 * g + 112 * b + 512) >> 10) + 128) as u8;
                    dst.v[i] = (((112 * r - 102 * g - 10 * b + 512) >> 10) + 128) as u8;
                }
            }
        }
    }

    #[test]
    fn every_path_gives_the_same_picture() {
        let (w, h) = (1282, 802); // 32로 나누어떨어지지 않는 폭, 큰 영역은 스레드로 나뉜다
        let pitch = w * 4 + 12;
        let src = noise(pitch * h);
        for rect in [
            Rect { x0: 0, y0: 0, x1: w, y1: h },
            Rect { x0: 2, y0: 6, x1: 2 + 34, y1: 10 },
            Rect { x0: 126, y0: 100, x1: 126 + 30, y1: 102 },
            Rect { x0: 640, y0: 0, x1: w, y1: 16 },
        ] {
            let mut want = I420::new(w, h);
            plain(&src, pitch, &mut want, rect);
            for fast in [false, has_avx2()] {
                let mut got = I420::new(w, h);
                convert_with(fast, &src, pitch, 1, &mut got, rect);
                assert!(got.y == want.y && got.u == want.u && got.v == want.v, "{rect:?} fast={fast}");
            }
        }
    }

    #[test]
    fn halving_gives_the_mean_of_four_pixels() {
        let (w, h) = (1284, 808);
        let pitch = w * 4 + 20;
        let src = noise(pitch * h);
        // 원본을 먼저 줄인 그림
        let (dw, dh) = (w / 2, h / 2);
        let mut small = vec![0u8; dw * dh * 4];
        for y in 0..dh {
            for x in 0..dw {
                for c in 0..4 {
                    let p = |dx: usize, dy: usize| src[(y * 2 + dy) * pitch + (x * 2 + dx) * 4 + c] as u32;
                    small[(y * dw + x) * 4 + c] = ((p(0, 0) + p(1, 0) + p(0, 1) + p(1, 1) + 2) / 4) as u8;
                }
            }
        }
        for rect in [Rect { x0: 0, y0: 0, x1: dw, y1: dh }, Rect { x0: 6, y0: 2, x1: 6 + 46, y1: 12 }] {
            let mut want = I420::new(dw, dh);
            plain(&small, dw * 4, &mut want, rect);
            for fast in [false, has_avx2()] {
                let mut got = I420::new(dw, dh);
                convert_with(fast, &src, pitch, 2, &mut got, rect);
                assert!(got.y == want.y && got.u == want.u && got.v == want.v, "{rect:?} fast={fast}");
            }
        }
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
