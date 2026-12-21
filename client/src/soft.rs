//! 소프트웨어 디코딩 + CPU 화면 출력 (OpenH264 + softbuffer).
//!
//! Windows 에서의 테스트용이자, 맥에서 하드웨어 경로에 문제가 있을 때 쓰는 예비 경로.
//! (맥 기본 경로는 VideoToolbox 하드웨어 디코딩 — mac/vt.rs)

use std::num::NonZeroU32;
use std::sync::{Arc, Mutex};

use openh264::decoder::Decoder;
use openh264::formats::YUVSource;
use winit::window::Window;

#[derive(Default)]
pub struct SoftFrame {
    pub width: usize,
    pub height: usize,
    /// 0x00RRGGBB
    pub pixels: Vec<u32>,
    pub serial: u64,
}

pub type SharedFrame = Arc<Mutex<SoftFrame>>;

pub struct SoftDecoder {
    dec: Option<Decoder>,
    slot: SharedFrame,
    scratch: Vec<u32>,
    need_key: bool,
}

impl SoftDecoder {
    pub fn new(slot: SharedFrame) -> Self {
        SoftDecoder { dec: None, slot, scratch: Vec::new(), need_key: true }
    }

    pub fn reset(&mut self) {
        self.dec = None;
        self.need_key = true;
    }

    /// Ok(true): 새 프레임, Ok(false): 출력 없음, Err: 키프레임 필요
    pub fn decode(&mut self, data: &[u8], keyframe: bool) -> Result<bool, ()> {
        if self.need_key && !keyframe {
            return Err(());
        }
        if self.dec.is_none() {
            self.dec = Some(Decoder::new().map_err(|_| ())?);
        }
        let dec = self.dec.as_mut().unwrap();
        let yuv = match dec.decode(data) {
            Ok(Some(y)) => y,
            Ok(None) => return Ok(false),
            Err(_) => {
                self.dec = None;
                self.need_key = true;
                return Err(());
            }
        };
        self.need_key = false;
        let (w, h) = yuv.dimensions();
        let (sy, su, sv) = yuv.strides();
        let (yp, up, vp) = (yuv.y(), yuv.u(), yuv.v());
        self.scratch.resize(w * h, 0);
        let planes = Planes { y: yp, u: up, v: vp, sy, su, sv, w };
        // 변환 시간 = 화면이 늦게 뜨는 시간. AVX2 로는 한 스레드로도 1ms 안팎이라 나누는 비용이 더 크고,
        // 없는 CPU 에서만 큰 화면을 여러 스레드로 나눈다
        let threads = if !has_avx2() && w * h >= 1_000_000 {
            std::thread::available_parallelism().map(|n| n.get()).unwrap_or(2).clamp(1, 4)
        } else {
            1
        };
        if threads == 1 {
            yuv_to_rgb(&planes, 0, h, &mut self.scratch);
        } else {
            let band = (h.div_ceil(threads) + 1) & !1;
            std::thread::scope(|sc| {
                for (i, chunk) in self.scratch.chunks_mut(band * w).enumerate() {
                    let p = &planes;
                    let y0 = i * band;
                    let y1 = (y0 + band).min(h);
                    sc.spawn(move || yuv_to_rgb(p, y0, y1, chunk));
                }
            });
        }
        let mut f = self.slot.lock().unwrap();
        std::mem::swap(&mut f.pixels, &mut self.scratch);
        f.width = w;
        f.height = h;
        f.serial += 1;
        Ok(true)
    }
}

struct Planes<'a> {
    y: &'a [u8],
    u: &'a [u8],
    v: &'a [u8],
    sy: usize,
    su: usize,
    sv: usize,
    w: usize,
}

/// 한 번에 많은 픽셀을 계산하는 명령(AVX2)을 이 CPU 에서 쓸 수 있는지
fn has_avx2() -> bool {
    #[cfg(target_arch = "x86_64")]
    return is_x86_feature_detected!("avx2");
    #[cfg(not(target_arch = "x86_64"))]
    false
}

/// BT.709 제한 범위 → RGB (호스트 convert.rs 의 역변환). `out` 은 y0 행부터.
fn yuv_to_rgb(p: &Planes, y0: usize, y1: usize, out: &mut [u32]) {
    #[cfg(target_arch = "x86_64")]
    {
        /// 같은 코드를 AVX2 명령으로 컴파일한 것
        #[target_feature(enable = "avx2")]
        unsafe fn wide(p: &Planes, y0: usize, y1: usize, out: &mut [u32]) {
            convert_rows(p, y0, y1, out)
        }
        if has_avx2() {
            return unsafe { wide(p, y0, y1, out) };
        }
    }
    convert_rows(p, y0, y1, out)
}

/// 색차(U/V)는 2x2 픽셀이 공유하므로 색차 계산을 픽셀마다 하지 않는다.
/// 두 픽셀씩 꼭 맞게 나눠야 컴파일러가 여러 픽셀을 한 번에 계산하는 코드를 만든다.
#[inline(always)]
fn convert_rows(p: &Planes, y0: usize, y1: usize, out: &mut [u32]) {
    #[inline(always)]
    fn tint(u: u8, v: u8) -> (i32, i32, i32) {
        let (d, e) = (u as i32 - 128, v as i32 - 128);
        (1836 * e, -218 * d - 546 * e, 2163 * d)
    }
    #[inline(always)]
    fn px(yv: u8, (rd, gd, bd): (i32, i32, i32)) -> u32 {
        let c = (yv as i32 - 16) * 1192 + 512;
        let r = ((c + rd) >> 10).clamp(0, 255) as u32;
        let g = ((c + gd) >> 10).clamp(0, 255) as u32;
        let b = ((c + bd) >> 10).clamp(0, 255) as u32;
        (r << 16) | (g << 8) | b
    }
    let (w, cw) = (p.w, p.w.div_ceil(2));
    for row in y0..y1 {
        let yr = &p.y[row * p.sy..][..w];
        let ur = &p.u[(row / 2) * p.su..][..cw];
        let vr = &p.v[(row / 2) * p.sv..][..cw];
        let o = &mut out[(row - y0) * w..][..w];
        for (((o2, y2), &u), &v) in o.chunks_exact_mut(2).zip(yr.chunks_exact(2)).zip(ur).zip(vr) {
            let t = tint(u, v);
            o2[0] = px(y2[0], t);
            o2[1] = px(y2[1], t);
        }
        if w % 2 == 1 {
            o[w - 1] = px(yr[w - 1], tint(ur[cw - 1], vr[cw - 1]));
        }
    }
}

pub struct SoftRenderer {
    _ctx: softbuffer::Context<Arc<Window>>,
    surface: softbuffer::Surface<Arc<Window>, Arc<Window>>,
    window: Arc<Window>,
    slot: SharedFrame,
    xmap: Vec<usize>,
}

impl SoftRenderer {
    pub fn new(window: Arc<Window>, slot: SharedFrame) -> Result<Self, String> {
        let ctx = softbuffer::Context::new(window.clone()).map_err(|e| e.to_string())?;
        let surface = softbuffer::Surface::new(&ctx, window.clone()).map_err(|e| e.to_string())?;
        Ok(SoftRenderer { _ctx: ctx, surface, window, slot, xmap: Vec::new() })
    }

    pub fn redraw(&mut self) {
        let size = self.window.inner_size();
        let (Some(ww), Some(wh)) = (NonZeroU32::new(size.width), NonZeroU32::new(size.height)) else { return };
        if self.surface.resize(ww, wh).is_err() {
            return;
        }
        let Ok(mut buf) = self.surface.buffer_mut() else { return };
        let (dw, dh) = (size.width as usize, size.height as usize);
        let frame = self.slot.lock().unwrap();
        if frame.width == 0 || frame.height == 0 {
            buf.fill(0);
        } else {
            let (fw, fh) = (frame.width, frame.height);
            let scale = (dw as f64 / fw as f64).min(dh as f64 / fh as f64);
            let tw = ((fw as f64 * scale) as usize).clamp(1, dw);
            let th = ((fh as f64 * scale) as usize).clamp(1, dh);
            let ox = (dw - tw) / 2;
            let oy = (dh - th) / 2;
            // 화면 바깥(레터박스)만 검게 칠한다 (전체를 지웠다 다시 그리지 않음)
            buf[..oy * dw].fill(0);
            buf[(oy + th) * dw..].fill(0);
            if tw < dw {
                for y in oy..oy + th {
                    buf[y * dw..y * dw + ox].fill(0);
                    buf[y * dw + ox + tw..(y + 1) * dw].fill(0);
                }
            }
            self.xmap.clear();
            self.xmap.extend((0..tw).map(|x| (x * fw / tw).min(fw - 1)));
            for y in 0..th {
                let sy = (y * fh / th).min(fh - 1);
                let src = &frame.pixels[sy * fw..sy * fw + fw];
                let dst = &mut buf[(oy + y) * dw + ox..(oy + y) * dw + ox + tw];
                if tw == fw {
                    dst.copy_from_slice(src);
                } else {
                    for (d, &sx) in dst.iter_mut().zip(self.xmap.iter()) {
                        *d = src[sx];
                    }
                }
            }
        }
        drop(frame);
        let _ = buf.present();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 빨라진 변환이 예전 픽셀 단위 공식과 똑같은 결과를 내는지
    #[test]
    fn yuv_matches_reference() {
        for w in [34, 67, 256] {
            check(w, 10);
        }
    }

    fn check(w: usize, h: usize) {
        let cw = w.div_ceil(2);
        let mut seed = 12345u32;
        let mut rnd = || {
            seed = seed.wrapping_mul(1103515245).wrapping_add(12345);
            (seed >> 16) as u8
        };
        let y: Vec<u8> = (0..w * h).map(|_| rnd()).collect();
        let u: Vec<u8> = (0..cw * h / 2).map(|_| rnd()).collect();
        let v: Vec<u8> = (0..cw * h / 2).map(|_| rnd()).collect();
        let p = Planes { y: &y, u: &u, v: &v, sy: w, su: cw, sv: cw, w };
        let mut out = vec![0u32; w * h];
        convert_rows(&p, 0, h, &mut out);
        for row in 0..h {
            for col in 0..w {
                let c = (y[row * w + col] as i32 - 16) * 1192;
                let d = u[(row / 2) * cw + col / 2] as i32 - 128;
                let e = v[(row / 2) * cw + col / 2] as i32 - 128;
                let r = ((c + 1836 * e + 512) >> 10).clamp(0, 255) as u32;
                let g = ((c - 218 * d - 546 * e + 512) >> 10).clamp(0, 255) as u32;
                let b = ((c + 2163 * d + 512) >> 10).clamp(0, 255) as u32;
                assert_eq!(out[row * w + col], (r << 16) | (g << 8) | b, "({col},{row})");
            }
        }
        // 이 CPU 에서 실제로 쓰는 쪽도, 띠로 나눠 변환해도 같아야 함
        let mut banded = vec![0u32; w * h];
        let (a, b) = banded.split_at_mut(4 * w);
        yuv_to_rgb(&p, 0, 4, a);
        yuv_to_rgb(&p, 4, h, b);
        assert_eq!(out, banded);
    }
}
