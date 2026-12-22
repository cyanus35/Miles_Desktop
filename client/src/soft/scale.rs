//! 원격 화면을 창 크기에 맞게 늘리거나 줄이기 (CPU).
//!
//! 창의 한 픽셀이 덮는 원격 화면 영역의 평균을 낸다 (면적 평균).
//! - 줄일 때: 가는 글자 획도 빠지지 않고 주변과 섞여 조금 옅어질 뿐이다.
//!   가장 가까운 픽셀 하나만 고르면 몇 줄에 하나씩 획이 통째로 빠져 글자가 거칠어진다.
//! - 정수배로 늘릴 때: 원본 픽셀을 그대로 키우므로 또렷하다.
//! - 그 밖의 배율로 늘릴 때: 원본 픽셀의 경계에 걸친 한 픽셀만 섞인다.
//! - 크기가 같으면 그대로 복사한다.
//!
//! 세로로 먼저 섞어 한 줄을 만들고, 그 줄을 가로로 섞는다. x86 에서는 바이트 여럿을 한 명령으로
//! 곱해 더하는 전용 코드(wide: AVX2, 없으면 SSSE3)를 쓴다. 결과는 일반 코드와 똑같고
//! (시험으로 확인), 일반 코드는 그 밖의 CPU 와 전용 코드가 남긴 줄 끝을 맡는다.

/// 가중치의 합. 채널 값(255) × 합이 16비트에 들어가야 한다
const ONE: usize = 128;
/// 반올림용 ONE/2, 16비트 칸 둘 (빨강·파랑 또는 초록·빈 칸)
const HALF: u32 = 0x0040_0040;

/// 쓸 수 있는 전용 코드
#[derive(Clone, Copy, PartialEq, Debug)]
#[cfg_attr(not(target_arch = "x86_64"), allow(dead_code))]
enum Simd {
    None,
    /// 윈도우 11 이 도는 CPU 에는 모두 있다
    Ssse3,
    Avx2,
}

impl Simd {
    fn detect() -> Simd {
        #[cfg(target_arch = "x86_64")]
        {
            if miles_common::has_avx2() {
                return Simd::Avx2;
            }
            if is_x86_feature_detected!("ssse3") {
                return Simd::Ssse3;
            }
        }
        Simd::None
    }
}

/// 한 방향(가로 또는 세로)으로 섞는 표
struct Axis {
    /// 원본 길이
    len: usize,
    /// 출력 픽셀마다 섞을 첫 원본 픽셀
    start: Vec<u32>,
    /// 출력 픽셀마다 `taps` 개의 가중치 (합 = ONE)
    weight: Vec<u8>,
    taps: usize,
}

impl Axis {
    /// 원본 `len` 픽셀을 `out` 픽셀로. 출력마다 원본 `min_taps` 개 이상을 이어서 본다
    fn new(len: usize, out: usize, min_taps: usize) -> Axis {
        // 정수로만 계산하려고 길이를 모두 out 배 한다:
        // 원본 j 는 [j·out, (j+1)·out), 출력 i 는 [i·len, (i+1)·len) 를 덮는다
        let span = |i: usize| (i * len / out, ((i + 1) * len - 1) / out);
        let need = (0..out).map(|i| span(i).1 - span(i).0 + 1).max().unwrap_or(1);
        let taps = need.max(min_taps).min(len);
        let mut start = Vec::with_capacity(out);
        let mut weight = vec![0u8; out * taps];
        for i in 0..out {
            let (first, last) = span(i);
            // 끝에서는 앞으로 당겨 원본 밖을 읽지 않게 한다 (당긴 만큼은 가중치 0)
            let s = first.min(len - taps);
            start.push(s as u32);
            // 겹친 넓이의 누적을 반올림해 나누면 가중치의 합이 정확히 ONE 이 된다
            let (lo, hi) = (i * len, (i + 1) * len);
            let (mut covered, mut given) = (0, 0);
            for j in first..=last {
                covered += hi.min((j + 1) * out) - lo.max(j * out);
                let upto = (covered * ONE + len / 2) / len;
                weight[i * taps + j - s] = (upto - given) as u8;
                given = upto;
            }
        }
        Axis { len, start, weight, taps }
    }

    /// 출력 i 의 (첫 원본, 가중치) 에서 앞뒤의 가중치 0 을 뺀 것
    fn trimmed(&self, i: usize) -> (usize, &[u8]) {
        let w = &self.weight[i * self.taps..][..self.taps];
        let a = w.iter().position(|&k| k != 0).unwrap_or(0);
        let b = w.iter().rposition(|&k| k != 0).map_or(w.len(), |b| b + 1);
        (self.start[i] as usize + a, &w[a..b])
    }
}

/// 픽셀 줄을 바이트로 (픽셀마다 채널 넷)
fn bytes(p: &[u32]) -> &[u8] {
    // u32 를 바이트로 보는 것은 늘 올바르다 (정렬 1, 같은 메모리)
    unsafe { std::slice::from_raw_parts(p.as_ptr().cast(), p.len() * 4) }
}

fn bytes_mut(p: &mut [u32]) -> &mut [u8] {
    unsafe { std::slice::from_raw_parts_mut(p.as_mut_ptr().cast(), p.len() * 4) }
}

/// 같은 너비의 원본 줄 N 개를 섞어 한 줄을 만든다 (픽셀 `from` 부터).
/// 채널끼리는 섞지 않으므로 바이트마다 따로: 채널마다 (Σ 가중치·값 + 64) >> 7
#[inline(always)]
fn mix_rows<const N: usize>(rows: [&[u32]; N], w: [u16; N], from: usize, out: &mut [u32]) {
    let n = out.len() * 4;
    let rows = rows.map(|r| &bytes(r)[..n]);
    let out = bytes_mut(out);
    for x in from * 4..n {
        let mut acc = ONE as u16 / 2;
        for k in 0..N {
            acc += rows[k][x] as u16 * w[k];
        }
        out[x] = (acc >> 7) as u8;
    }
}

/// 원본의 `first` 번째 줄부터 가중치 `w` 로 섞어 한 줄(`out`, 원본 너비)을 만든다
#[inline(always)]
fn mix_rows_from(src: &[u32], first: usize, w: &[u8], simd: Simd, acc: &mut Vec<u16>, out: &mut [u32]) {
    let width = out.len();
    let row = |k: usize| &src[(first + k) * width..][..width];
    let w16 = |k: usize| w[k] as u16;
    #[allow(unused_mut)]
    let mut done = 0;
    if simd != Simd::None && (2..=4).contains(&w.len()) {
        #[cfg(target_arch = "x86_64")]
        {
            // 모자란 자리는 가중치 0 (줄은 아무거나)
            let rows = [0, 1, 2, 3].map(|k| row(k.min(w.len() - 1)));
            let w4 = [0, 1, 2, 3].map(|k| w.get(k).copied().unwrap_or(0));
            done = unsafe {
                match (simd, w.len()) {
                    (Simd::Avx2, 2) => wide::avx2::mix_rows::<1>(rows, w4, out),
                    (Simd::Avx2, _) => wide::avx2::mix_rows::<2>(rows, w4, out),
                    (_, 2) => wide::ssse3::mix_rows::<1>(rows, w4, out),
                    _ => wide::ssse3::mix_rows::<2>(rows, w4, out),
                }
            };
        }
    }
    match w.len() {
        1 => out.copy_from_slice(row(0)),
        2 => mix_rows([row(0), row(1)], [w16(0), w16(1)], done, out),
        3 => mix_rows([row(0), row(1), row(2)], [w16(0), w16(1), w16(2)], done, out),
        4 => mix_rows([row(0), row(1), row(2), row(3)], [w16(0), w16(1), w16(2), w16(3)], done, out),
        // 창이 원격 화면의 1/3 보다 낮을 때: 한 줄씩 누적한다
        _ => {
            acc.clear();
            acc.resize(width * 4, ONE as u16 / 2);
            for k in 0..w.len() {
                for (a, &b) in acc.iter_mut().zip(bytes(row(k))) {
                    *a += b as u16 * w16(k);
                }
            }
            for (o, &a) in bytes_mut(out).iter_mut().zip(acc.iter()) {
                *o = (a >> 7) as u8;
            }
        }
    }
}

/// 한 줄(`line`, 원본 너비)을 가로로 섞어 `out` 을 채운다
#[inline(always)]
fn mix_cols(line: &[u32], ax: &Axis, simd: Simd, out: &mut [u32]) {
    #[allow(unused_mut)]
    let mut done = 0;
    if simd != Simd::None && ax.taps == 4 {
        #[cfg(target_arch = "x86_64")]
        {
            done = unsafe {
                match simd {
                    Simd::Avx2 => wide::avx2::mix_cols(line, ax, out),
                    _ => wide::ssse3::mix_cols(line, ax, out),
                }
            };
        }
    }
    // 출력 픽셀 하나씩: 채널마다 16비트 칸 (빨강·파랑 / 초록·빈 칸), 넘치지 않음: 255 × ONE < 65536
    let t = ax.taps;
    for i in done..out.len() {
        let s = ax.start[i] as usize;
        let (mut rb, mut ag) = (HALF, HALF);
        for (&p, &w) in line[s..s + t].iter().zip(&ax.weight[i * t..i * t + t]) {
            rb += (p & 0x00FF_00FF) * w as u32;
            ag += ((p >> 8) & 0x00FF_00FF) * w as u32;
        }
        out[i] = ((rb >> 7) & 0x00FF_00FF) | ((ag << 1) & 0xFF00_FF00);
    }
}

/// 바이트 여럿을 한 명령으로 곱해 더하는 전용 코드. 결과는 일반 코드와 똑같다:
/// 채널마다 (Σ 가중치·값 + 64) >> 7.
///
/// 곱셈 명령(pmaddubsw)은 한쪽이 부호 없는 바이트, 다른 쪽이 부호 있는 바이트(127 까지)다.
/// - 세로: 픽셀을 부호 없는 쪽에, 가중치를 다른 쪽에. 둘 이상 섞는 줄의 가중치는 늘 127 이하다.
/// - 가로: 출력 하나가 원본 한 픽셀 안에 들면 가중치가 128 이라, 가중치를 부호 없는 쪽에 두고
///   픽셀 값을 128 뺀 채로 곱한다. 가중치 합이 128 이라 결과는 정확히 128 작고, 마지막에 되돌린다.
/// - 가로 표는 출력마다 원본 네 픽셀(16바이트)과 그 가중치 4바이트다 (`taps == 4`).
#[cfg(target_arch = "x86_64")]
mod wide {
    /// 256비트: 8 픽셀씩
    pub mod avx2 {
        use std::arch::x86_64::*;

        /// 원본 줄 `2 × PAIRS` 개를 섞어 한 줄을 만들고, 처리한 픽셀 수를 돌려준다 (나머지는 일반 코드가)
        #[target_feature(enable = "avx2")]
        pub unsafe fn mix_rows<const PAIRS: usize>(rows: [&[u32]; 4], w: [u8; 4], out: &mut [u32]) -> usize {
            let n = out.len() / 8 * 8;
            assert!(rows.iter().all(|r| r.len() >= n) && w.iter().all(|&k| k < 128));
            // ((x·256 >> 14) + 1) >> 1 = (x + 64) >> 7
            let round = _mm256_set1_epi16(256);
            let wp = [_mm256_set1_epi16(i16::from_le_bytes([w[0], w[1]])), _mm256_set1_epi16(i16::from_le_bytes([w[2], w[3]]))];
            for i in (0..n).step_by(8) {
                let (mut lo, mut hi) = (_mm256_setzero_si256(), _mm256_setzero_si256());
                for p in 0..PAIRS {
                    let a = _mm256_loadu_si256(rows[2 * p].as_ptr().add(i) as *const __m256i);
                    let b = _mm256_loadu_si256(rows[2 * p + 1].as_ptr().add(i) as *const __m256i);
                    // 두 줄의 같은 바이트를 나란히 놓고 곱해 더한다 (합 ≤ 255 × 128, 넘치지 않음)
                    lo = _mm256_add_epi16(lo, _mm256_maddubs_epi16(_mm256_unpacklo_epi8(a, b), wp[p]));
                    hi = _mm256_add_epi16(hi, _mm256_maddubs_epi16(_mm256_unpackhi_epi8(a, b), wp[p]));
                }
                let r = _mm256_packus_epi16(_mm256_mulhrs_epi16(lo, round), _mm256_mulhrs_epi16(hi, round));
                _mm256_storeu_si256(out.as_mut_ptr().add(i) as *mut __m256i, r);
            }
            n
        }

        /// 한 줄을 가로로 섞어 `out` 을 채우고, 처리한 출력 수를 돌려준다 (나머지는 일반 코드가)
        #[target_feature(enable = "avx2")]
        pub unsafe fn mix_cols(line: &[u32], ax: &super::super::Axis, out: &mut [u32]) -> usize {
            // Axis::new 가 start + taps ≤ len 으로 만들므로 16바이트씩 읽어도 줄 안이다
            assert!(line.len() == ax.len && ax.taps == 4 && out.len() == ax.start.len());
            let n = out.len() / 8 * 8;
            let window = |i: usize| line.as_ptr().add(ax.start[i] as usize) as *const __m128i;
            // 픽셀 넷의 바이트를 채널끼리: [B0 B1 B2 B3 G0 .. R0 .. 빈칸0 ..]
            let order = _mm256_broadcastsi128_si256(_mm_setr_epi8(0, 4, 8, 12, 1, 5, 9, 13, 2, 6, 10, 14, 3, 7, 11, 15));
            let flip = _mm256_set1_epi8(-128);
            let ones = _mm256_set1_epi16(1);
            let round = _mm256_set1_epi16(256);
            for i in (0..n).step_by(8) {
                // 출력 8 픽셀의 가중치: 아래 반쪽에 i..i+3, 위 반쪽에 i+4..i+7
                let w8 = _mm256_loadu_si256(ax.weight.as_ptr().add(i * 4) as *const __m256i);
                let mut sum = [_mm256_setzero_si256(); 4];
                // 출력 i+k 를 아래 반쪽, i+k+4 를 위 반쪽에 두면 마지막에 묶을 때 순서대로 나온다.
                // 가중치 4바이트를 채널마다 되풀이해 이웃한 둘씩 곱해 더하고 (합 ≤ 128 × 128),
                // 다시 둘씩 더하면 채널마다 한 값 (32비트)
                macro_rules! pair {
                    ($k:literal) => {{
                        let lo = _mm256_castsi128_si256(_mm_loadu_si128(window(i + $k)));
                        let hi = _mm256_broadcastsi128_si256(_mm_loadu_si128(window(i + $k + 4)));
                        let px = _mm256_xor_si256(_mm256_shuffle_epi8(_mm256_blend_epi32(lo, hi, 0xF0), order), flip);
                        sum[$k] = _mm256_madd_epi16(_mm256_maddubs_epi16(_mm256_shuffle_epi32(w8, $k * 0x55), px), ones);
                    }};
                }
                pair!(0);
                pair!(1);
                pair!(2);
                pair!(3);
                let a = _mm256_mulhrs_epi16(_mm256_packs_epi32(sum[0], sum[1]), round);
                let b = _mm256_mulhrs_epi16(_mm256_packs_epi32(sum[2], sum[3]), round);
                let r = _mm256_xor_si256(_mm256_packs_epi16(a, b), flip);
                _mm256_storeu_si256(out.as_mut_ptr().add(i) as *mut __m256i, r);
            }
            n
        }
    }

    /// 128비트: 4 픽셀씩 (AVX2 가 없는 CPU 용, 하는 일은 avx2 와 같다)
    pub mod ssse3 {
        use std::arch::x86_64::*;

        #[target_feature(enable = "ssse3")]
        pub unsafe fn mix_rows<const PAIRS: usize>(rows: [&[u32]; 4], w: [u8; 4], out: &mut [u32]) -> usize {
            let n = out.len() / 4 * 4;
            assert!(rows.iter().all(|r| r.len() >= n) && w.iter().all(|&k| k < 128));
            let round = _mm_set1_epi16(256);
            let wp = [_mm_set1_epi16(i16::from_le_bytes([w[0], w[1]])), _mm_set1_epi16(i16::from_le_bytes([w[2], w[3]]))];
            for i in (0..n).step_by(4) {
                let (mut lo, mut hi) = (_mm_setzero_si128(), _mm_setzero_si128());
                for p in 0..PAIRS {
                    let a = _mm_loadu_si128(rows[2 * p].as_ptr().add(i) as *const __m128i);
                    let b = _mm_loadu_si128(rows[2 * p + 1].as_ptr().add(i) as *const __m128i);
                    lo = _mm_add_epi16(lo, _mm_maddubs_epi16(_mm_unpacklo_epi8(a, b), wp[p]));
                    hi = _mm_add_epi16(hi, _mm_maddubs_epi16(_mm_unpackhi_epi8(a, b), wp[p]));
                }
                let r = _mm_packus_epi16(_mm_mulhrs_epi16(lo, round), _mm_mulhrs_epi16(hi, round));
                _mm_storeu_si128(out.as_mut_ptr().add(i) as *mut __m128i, r);
            }
            n
        }

        #[target_feature(enable = "ssse3")]
        pub unsafe fn mix_cols(line: &[u32], ax: &super::super::Axis, out: &mut [u32]) -> usize {
            assert!(line.len() == ax.len && ax.taps == 4 && out.len() == ax.start.len());
            let n = out.len() / 4 * 4;
            let window = |i: usize| line.as_ptr().add(ax.start[i] as usize) as *const __m128i;
            let order = _mm_setr_epi8(0, 4, 8, 12, 1, 5, 9, 13, 2, 6, 10, 14, 3, 7, 11, 15);
            let flip = _mm_set1_epi8(-128);
            let ones = _mm_set1_epi16(1);
            let round = _mm_set1_epi16(256);
            for i in (0..n).step_by(4) {
                let w4 = _mm_loadu_si128(ax.weight.as_ptr().add(i * 4) as *const __m128i);
                macro_rules! one {
                    ($k:literal) => {{
                        let px = _mm_xor_si128(_mm_shuffle_epi8(_mm_loadu_si128(window(i + $k)), order), flip);
                        _mm_madd_epi16(_mm_maddubs_epi16(_mm_shuffle_epi32(w4, $k * 0x55), px), ones)
                    }};
                }
                let a = _mm_mulhrs_epi16(_mm_packs_epi32(one!(0), one!(1)), round);
                let b = _mm_mulhrs_epi16(_mm_packs_epi32(one!(2), one!(3)), round);
                _mm_storeu_si128(out.as_mut_ptr().add(i) as *mut __m128i, _mm_xor_si128(_mm_packs_epi16(a, b), flip));
            }
            n
        }
    }
}

/// 크기가 다른 원격 화면을 창에 그린다. 표는 크기가 바뀔 때만 다시 만든다
#[derive(Default)]
pub struct Scaler {
    size: (usize, usize, usize, usize),
    tables: Option<Tables>,
    /// 세로로 섞은 한 줄
    line: Vec<u32>,
    acc: Vec<u16>,
}

struct Tables {
    cols: Axis,
    rows: Axis,
    simd: Simd,
}

impl Scaler {
    /// `src` (fw × fh) 를 `dst` 에 tw × th 로 그린다. dst 의 줄 간격은 `stride` 픽셀
    pub fn draw(&mut self, src: &[u32], (fw, fh): (usize, usize), dst: &mut [u32], stride: usize, (tw, th): (usize, usize)) {
        assert!(fw > 0 && fh > 0 && tw > 0 && th > 0 && src.len() >= fw * fh);
        assert!(stride >= tw && dst.len() >= (th - 1) * stride + tw);
        if (fw, fh) == (tw, th) {
            for y in 0..th {
                dst[y * stride..][..tw].copy_from_slice(&src[y * fw..][..fw]);
            }
            return;
        }
        self.prepare(fw, fh, tw, th, Simd::detect());
        #[cfg(target_arch = "x86_64")]
        {
            /// 같은 코드를 AVX2 명령으로 컴파일한 것
            #[target_feature(enable = "avx2")]
            unsafe fn wide_rows(s: &mut Scaler, src: &[u32], dst: &mut [u32], stride: usize, th: usize) {
                s.rows(src, dst, stride, th)
            }
            if miles_common::has_avx2() {
                return unsafe { wide_rows(self, src, dst, stride, th) };
            }
        }
        self.rows(src, dst, stride, th)
    }

    fn prepare(&mut self, fw: usize, fh: usize, tw: usize, th: usize, simd: Simd) {
        if self.size == (fw, fh, tw, th) && self.tables.as_ref().is_some_and(|t| t.simd == simd) {
            return;
        }
        // 전용 코드는 가로로 출력마다 원본 네 픽셀을 읽는다 (원본이 그보다 좁으면 그만큼)
        let cols = Axis::new(fw, tw, if simd == Simd::None { 1 } else { 4 });
        self.tables = Some(Tables { cols, rows: Axis::new(fh, th, 1), simd });
        self.size = (fw, fh, tw, th);
        self.line.resize(fw, 0);
    }

    #[inline(always)]
    fn rows(&mut self, src: &[u32], dst: &mut [u32], stride: usize, th: usize) {
        let Scaler { tables: Some(t), line, acc, .. } = self else { return };
        let (fw, tw) = (t.cols.len, t.cols.start.len());
        for y in 0..th {
            let out = &mut dst[y * stride..][..tw];
            let (first, w) = t.rows.trimmed(y);
            if tw == fw {
                // 가로 크기가 같으면 세로로 섞은 줄을 바로 창에 쓴다
                mix_rows_from(src, first, w, t.simd, acc, out);
                continue;
            }
            // 원본 한 줄이면 섞지 않고 그 줄을 그대로 가로로 섞는다
            let mixed: &[u32] = if w.len() == 1 {
                &src[first * fw..][..fw]
            } else {
                mix_rows_from(src, first, w, t.simd, acc, line);
                line
            };
            mix_cols(mixed, &t.cols, t.simd, out);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noise(n: usize, seed: u32) -> Vec<u32> {
        let mut s = seed;
        (0..n)
            .map(|_| {
                s = s.wrapping_mul(1664525).wrapping_add(1013904223);
                (s >> 8) & 0x00FF_FFFF
            })
            .collect()
    }

    fn draw(src: &[u32], fw: usize, fh: usize, tw: usize, th: usize) -> Vec<u32> {
        let mut dst = vec![0u32; tw * th];
        Scaler::default().draw(src, (fw, fh), &mut dst, tw, (tw, th));
        dst
    }

    /// 정해 준 코드로만
    fn draw_with(simd: Simd, src: &[u32], fw: usize, fh: usize, tw: usize, th: usize) -> Vec<u32> {
        let mut s = Scaler::default();
        let mut dst = vec![0u32; tw * th];
        s.prepare(fw, fh, tw, th, simd);
        s.rows(src, &mut dst, tw, th);
        dst
    }

    /// 실수로 계산한 면적 평균
    fn exact(src: &[u32], fw: usize, fh: usize, tw: usize, th: usize) -> Vec<[f64; 3]> {
        let cover = |len: usize, out: usize, i: usize, j: usize| {
            let (a, b) = (i as f64 * len as f64 / out as f64, (i + 1) as f64 * len as f64 / out as f64);
            ((b.min(j as f64 + 1.0) - a.max(j as f64)).max(0.0)) / (b - a)
        };
        // 출력 i 와 겹칠 수 있는 원본 범위
        let near = |len: usize, out: usize, i: usize| (i * len / out)..((i + 1) * len).div_ceil(out).min(len);
        let mut out = vec![[0.0; 3]; tw * th];
        for y in 0..th {
            for x in 0..tw {
                let mut c = [0.0; 3];
                for sy in near(fh, th, y) {
                    let wy = cover(fh, th, y, sy);
                    for sx in near(fw, tw, x) {
                        let w = wy * cover(fw, tw, x, sx);
                        let p = src[sy * fw + sx];
                        for (k, c) in c.iter_mut().enumerate() {
                            *c += w * ((p >> (16 - 8 * k)) & 255) as f64;
                        }
                    }
                }
                out[y * tw + x] = c;
            }
        }
        out
    }

    fn channels(p: u32) -> [i32; 3] {
        [(p >> 16 & 255) as i32, (p >> 8 & 255) as i32, (p & 255) as i32]
    }

    const SIZES: [(usize, usize); 10] = [(1, 1), (2, 3), (3, 2), (4, 4), (5, 7), (7, 5), (16, 9), (33, 17), (64, 36), (101, 57)];

    /// 원본·출력 크기를 여러 가지로: 홀수, 1 픽셀, 같은 크기, 늘리기와 줄이기
    #[test]
    fn close_to_exact_area_average() {
        for &(fw, fh) in &SIZES {
            for &(tw, th) in &SIZES {
                let src = noise(fw * fh, (fw * 31 + fh) as u32);
                let got = draw(&src, fw, fh, tw, th);
                // 이 CPU 의 전용 코드와 일반 코드가 똑같다
                assert_eq!(draw_with(Simd::None, &src, fw, fh, tw, th), got, "{fw}x{fh}→{tw}x{th}");
                let want = exact(&src, fw, fh, tw, th);
                for (i, (&g, w)) in got.iter().zip(&want).enumerate() {
                    assert_eq!(g >> 24, 0);
                    for (k, (g, w)) in channels(g).iter().zip(w).enumerate() {
                        // 가중치를 1/128 단위로 맞추고 세로·가로에서 한 번씩 반올림한 만큼만 다르다
                        assert!((*g as f64 - w).abs() <= 2.0, "{fw}x{fh}→{tw}x{th} #{i} ch{k}: {g} vs {w:.2}");
                    }
                }
            }
        }
    }

    /// 이 CPU 에서 쓸 수 있는 전용 코드(AVX2, SSSE3)가 일반 코드와 똑같은 결과를 내는지
    #[test]
    fn simd_matches_plain() {
        let mut kinds = vec![];
        #[cfg(target_arch = "x86_64")]
        {
            if is_x86_feature_detected!("avx2") {
                kinds.push(Simd::Avx2);
            }
            if is_x86_feature_detected!("ssse3") {
                kinds.push(Simd::Ssse3);
            }
        }
        // 실제 화면 너비들 (줄 수는 시험 시간 때문에 적게). 모두 전용 가로 코드를 쓰는 크기
        let sizes = [(1920, 6, 960, 3), (3840, 6, 2880, 4), (1920, 7, 1583, 6), (3840, 9, 3583, 8), (1280, 4, 1920, 6), (1920, 9, 662, 3)];
        for &(fw, _, tw, _) in &sizes {
            assert_eq!(Axis::new(fw, tw, 4).taps, 4, "{fw}→{tw}");
        }
        let odd = [(37, 23, 19, 11), (8, 8, 7, 3), (9, 4, 17, 4), (4, 4, 3, 3), (300, 2, 299, 1), (5, 5, 21, 21), (3840, 4, 1000, 3)];
        let narrow = (1..=40).map(|tw| (41, 3, tw, 2));
        for (fw, fh, tw, th) in sizes.into_iter().chain(odd).chain(narrow) {
            let src = noise(fw * fh, (fw + tw) as u32);
            let plain = draw_with(Simd::None, &src, fw, fh, tw, th);
            for &k in &kinds {
                assert_eq!(draw_with(k, &src, fw, fh, tw, th), plain, "{k:?} {fw}x{fh}→{tw}x{th}");
            }
        }
    }

    #[test]
    fn same_size_is_a_copy() {
        let src = noise(13 * 7, 3);
        // 창 안의 일부(레터박스 안쪽)에 그릴 때도
        let mut dst = vec![0xDEAD_BEEFu32; 20 * 7];
        Scaler::default().draw(&src, (13, 7), &mut dst[2..], 20, (13, 7));
        for y in 0..7 {
            assert_eq!(&dst[y * 20 + 2..y * 20 + 15], &src[y * 13..y * 13 + 13]);
            assert!(dst[y * 20..y * 20 + 2].iter().chain(&dst[y * 20 + 15..y * 20 + 20]).all(|&p| p == 0xDEAD_BEEF));
        }
    }

    #[test]
    fn flat_stays_flat() {
        for &(fw, fh) in &SIZES {
            for &(tw, th) in &SIZES {
                let src = vec![0x00C8_6432u32; fw * fh];
                assert!(draw(&src, fw, fh, tw, th).iter().all(|&p| p == 0x00C8_6432), "{fw}x{fh}→{tw}x{th}");
            }
        }
    }

    /// 정수배로 늘리면 픽셀을 그대로 키운다 (번지지 않는다)
    #[test]
    fn whole_multiples_stay_sharp() {
        let src = noise(9 * 5, 11);
        for k in [2, 3] {
            let got = draw(&src, 9, 5, 9 * k, 5 * k);
            for y in 0..5 * k {
                for x in 0..9 * k {
                    assert_eq!(got[y * 9 * k + x], src[y / k * 9 + x / k]);
                }
            }
        }
    }

    /// 절반으로 줄이면 2×2 평균 (세로 먼저, 반올림은 각각)
    #[test]
    fn half_is_two_by_two_average() {
        let src = noise(10 * 6, 5);
        let got = draw(&src, 10, 6, 5, 3);
        let avg = |a: u32, b: u32| {
            let c = |s: u32| ((a >> s & 255) + (b >> s & 255)).div_ceil(2) << s;
            c(16) | c(8) | c(0)
        };
        for y in 0..3 {
            for x in 0..5 {
                let at = |dx: usize, dy: usize| src[(2 * y + dy) * 10 + 2 * x + dx];
                let want = avg(avg(at(0, 0), at(0, 1)), avg(at(1, 0), at(1, 1)));
                assert_eq!(got[y * 5 + x], want, "({x},{y})");
            }
        }
    }

    /// 한 픽셀 굵기의 선은 줄여도 남는다 (가장 가까운 픽셀만 고르면 몇 개에 하나씩 사라졌다)
    #[test]
    fn thin_lines_survive() {
        let (fw, fh) = (40, 20);
        for col in [0, 1, 18, 19, 38, 39] {
            let src: Vec<u32> = (0..fw * fh).map(|i| if i % fw == col { 0 } else { 0x00FF_FFFF }).collect();
            for tw in [20, 17, 31] {
                let got = draw(&src, fw, fh, tw, 10);
                let darkest = (0..tw).map(|x| got[5 * tw + x] & 255).min().unwrap();
                // 선이 두 출력 픽셀에 걸쳐도 한쪽은 선 몫의 절반 이상을 받는다
                assert!(darkest <= 255 - 255 * tw as u32 / fw as u32 / 2 + 2, "col {col} → {tw}: {darkest}");
            }
        }
    }

    /// 모서리 픽셀도 제 몫만큼 들어간다 (가장자리를 잘못 읽지 않는다)
    #[test]
    fn corners_count() {
        let (fw, fh, tw, th) = (7, 5, 3, 2);
        for (cx, cy) in [(0, 0), (fw - 1, 0), (0, fh - 1), (fw - 1, fh - 1)] {
            let mut src = vec![0u32; fw * fh];
            src[cy * fw + cx] = 0x00FF_FFFF;
            let got = draw(&src, fw, fh, tw, th);
            let want = exact(&src, fw, fh, tw, th);
            let (ox, oy) = (if cx == 0 { 0 } else { tw - 1 }, if cy == 0 { 0 } else { th - 1 });
            for (i, (&g, w)) in got.iter().zip(&want).enumerate() {
                let lit = i == oy * tw + ox;
                assert_eq!(g & 255 != 0, lit, "corner ({cx},{cy}) → #{i}");
                assert!(((g & 255) as f64 - w[2]).abs() <= 2.0);
            }
        }
    }

    #[test]
    fn weights_add_up() {
        for len in [1, 2, 3, 4, 5, 7, 64, 1080, 1920] {
            for out in [1, 2, 3, 5, 8, 99, 540, 1111, 1535, 1920, 2250] {
                for min_taps in [1, 4] {
                    let ax = Axis::new(len, out, min_taps);
                    assert_eq!(ax.start.len(), out);
                    for i in 0..out {
                        assert!(ax.start[i] as usize + ax.taps <= len);
                        let sum: usize = ax.weight[i * ax.taps..][..ax.taps].iter().map(|&w| w as usize).sum();
                        assert_eq!(sum, ONE, "{len}→{out} #{i}");
                    }
                }
            }
        }
    }
}
