//! `Miles_Desktop_Host --bench`: 실제 화면으로 캡처/변환/인코딩 성능과 화질(PSNR)을 측정.

use std::time::{Duration, Instant};

use openh264::decoder::Decoder;
use openh264::formats::YUVSource;

use crate::platform::capture::{self, Capturer};
use crate::types::IRect;
use crate::convert::{self, Rect, I420};
use crate::encoder::{EncodeSettings, H264};
use crate::session::HostSettings;

fn psnr_y(a: &I420, dec: &impl YUVSource) -> f64 {
    let (w, h) = (a.width, a.height);
    let stride = dec.strides().0;
    let y = dec.y();
    let mut se = 0u64;
    for row in 0..h {
        for col in 0..w {
            let d = a.y[row * w + col] as i64 - y[row * stride + col] as i64;
            se += (d * d) as u64;
        }
    }
    let mse = se as f64 / (w * h) as f64;
    if mse == 0.0 {
        99.0
    } else {
        10.0 * (255.0 * 255.0 / mse).log10()
    }
}

/// I420 → 24비트 BMP (BT.709 제한 범위 역변환)
fn save_bmp(path: &std::path::Path, dec: &impl YUVSource) {
    let (w, h) = dec.dimensions();
    let (sy, su, _) = dec.strides();
    let (yp, up, vp) = (dec.y(), dec.u(), dec.v());
    let row_size = (w * 3 + 3) & !3;
    let mut data = vec![0u8; 54 + row_size * h];
    data[0..2].copy_from_slice(b"BM");
    data[2..6].copy_from_slice(&((54 + row_size * h) as u32).to_le_bytes());
    data[10..14].copy_from_slice(&54u32.to_le_bytes());
    data[14..18].copy_from_slice(&40u32.to_le_bytes());
    data[18..22].copy_from_slice(&(w as i32).to_le_bytes());
    data[22..26].copy_from_slice(&(-(h as i32)).to_le_bytes());
    data[26..28].copy_from_slice(&1u16.to_le_bytes());
    data[28..30].copy_from_slice(&24u16.to_le_bytes());
    for row in 0..h {
        for col in 0..w {
            let c = (yp[row * sy + col] as i32 - 16) * 1192;
            let d = up[(row / 2) * su + col / 2] as i32 - 128;
            let e = vp[(row / 2) * su + col / 2] as i32 - 128;
            let r = ((c + 1836 * e + 512) >> 10).clamp(0, 255) as u8;
            let g = ((c - 218 * d - 546 * e + 512) >> 10).clamp(0, 255) as u8;
            let b = ((c + 2163 * d + 512) >> 10).clamp(0, 255) as u8;
            let o = 54 + row * row_size + col * 3;
            data[o] = b;
            data[o + 1] = g;
            data[o + 2] = r;
        }
    }
    let _ = std::fs::write(path, data);
}

fn shift_up(src: &I420, rows: usize) -> I420 {
    let mut out = I420::new(src.width, src.height);
    let (w, h) = (src.width, src.height);
    for y in 0..h {
        let sy = (y + rows) % h;
        out.y[y * w..(y + 1) * w].copy_from_slice(&src.y[sy * w..(sy + 1) * w]);
    }
    let (cw, ch) = (w / 2, h / 2);
    for y in 0..ch {
        let sy = (y + rows / 2) % ch;
        out.u[y * cw..(y + 1) * cw].copy_from_slice(&src.u[sy * cw..(sy + 1) * cw]);
        out.v[y * cw..(y + 1) * cw].copy_from_slice(&src.v[sy * cw..(sy + 1) * cw]);
    }
    out
}

pub fn run(settings: &HostSettings) {
    let monitors = capture::enumerate_monitors().expect("모니터 열거");
    println!("모니터 {}개:", monitors.len());
    for (i, m) in monitors.iter().enumerate() {
        let r = m.rect;
        println!("  [{i}] {} ({},{})-({},{})", m.name, r.left, r.top, r.right, r.bottom);
    }
    let mon = &monitors[settings.monitor.min(monitors.len() - 1)];
    let mut cap = Capturer::new(mon).expect("캡처 시작");
    let t = Instant::now();
    while !cap.has_image() && t.elapsed() < Duration::from_secs(3) {
        let _ = cap.acquire(100);
    }
    assert!(cap.has_image(), "첫 프레임을 받지 못했습니다");
    let (w, h) = (cap.width as usize & !1, cap.height as usize & !1);
    println!("캡처 해상도: {w}x{h}");

    // 1) 전체 화면 읽기 + 변환 시간
    let mut img = I420::new(w, h);
    let full = Rect { x0: 0, y0: 0, x1: w, y1: h };
    let mut times = Vec::new();
    for _ in 0..10 {
        let t = Instant::now();
        cap.readback(true, &[], |data, pitch| convert::convert_rect(data, pitch, 1, &mut img, full)).unwrap();
        times.push(t.elapsed().as_secs_f64() * 1000.0);
    }
    times.sort_by(|a, b| a.partial_cmp(b).unwrap());
    println!("전체 화면 GPU→CPU 읽기 + BGRA→I420 변환: 중앙값 {:.2}ms", times[times.len() / 2]);
    let t = Instant::now();
    cap.readback(false, &[IRect { left: 100, top: 100, right: 400, bottom: 130 }], |data, pitch| {
        convert::convert_rect(data, pitch, 1, &mut img, Rect { x0: 100, y0: 100, x1: 400, y1: 130 })
    })
    .unwrap();
    println!("작은 영역(300x30, 타이핑 수준) 읽기+변환: {:.3}ms", t.elapsed().as_secs_f64() * 1000.0);

    let out_dir = std::env::current_exe().unwrap().parent().unwrap().to_path_buf();

    // 2) 인코더 설정별 비교
    let base = settings.encode;
    let variants: Vec<(&str, EncodeSettings)> = vec![
        ("기본 설정", base),
        ("카메라 모드 1스레드", EncodeSettings { screen: false, threads: 1, ..base }),
        ("카메라 모드 4스레드", EncodeSettings { screen: false, threads: 4, ..base }),
        ("카메라 모드 8스레드", EncodeSettings { screen: false, threads: 8, ..base }),
        ("화면 모드 1스레드", EncodeSettings { screen: true, threads: 1, ..base }),
        ("화면 모드 4스레드", EncodeSettings { screen: true, threads: 4, ..base }),
        ("화면 모드 8스레드", EncodeSettings { screen: true, threads: 8, ..base }),
    ];
    for (vi, (name, s)) in variants.iter().enumerate() {
        let mut enc = H264::new(s).unwrap();
        let mut dec = Decoder::new().unwrap();
        let mut buf = Vec::new();
        println!("\n▶ {name}");
        // 키프레임 + 정지화면 보정 프레임
        for i in 0..4 {
            let t = Instant::now();
            let key = enc.encode(&img, i == 0, i as u64 * 16, &mut buf).unwrap();
            let et = t.elapsed().as_secs_f64() * 1000.0;
            let t = Instant::now();
            let d = dec.decode(&buf).unwrap();
            let dt = t.elapsed().as_secs_f64() * 1000.0;
            let p = d.as_ref().map(|d| psnr_y(&img, d)).unwrap_or(0.0);
            println!(
                "  {} 프레임 {}: {:>7.1} KB  인코딩 {:>5.1}ms  디코딩 {:>4.1}ms  PSNR-Y {:.2} dB",
                if key { "키" } else { "보정" },
                i,
                buf.len() as f64 / 1024.0,
                et,
                dt,
                p
            );
            if vi == 0 && (i == 0 || i == 3) {
                if let Some(d) = d.as_ref() {
                    save_bmp(&out_dir.join(format!("bench_frame{i}.bmp")), d);
                }
            }
        }
        // 스크롤 (프레임마다 24줄씩 위로)
        let mut total = 0usize;
        let mut et = 0.0;
        let mut ps = 0.0;
        let n = 30;
        for i in 1..=n {
            let f = shift_up(&img, i * 24);
            let t = Instant::now();
            enc.encode(&f, false, 100 + i as u64 * 16, &mut buf).unwrap();
            et += t.elapsed().as_secs_f64() * 1000.0;
            total += buf.len();
            if let Ok(Some(d)) = dec.decode(&buf) {
                ps += psnr_y(&f, &d);
            }
        }
        println!(
            "  스크롤 {n}프레임: 평균 {:>6.1} KB/프레임 ({:.1} Mbps @60fps)  인코딩 {:.1}ms  PSNR-Y {:.2} dB",
            total as f64 / n as f64 / 1024.0,
            total as f64 * 8.0 / n as f64 * 60.0 / 1e6,
            et / n as f64,
            ps / n as f64
        );
        // 타이핑 (작은 영역만 변화)
        let mut f = shift_up(&img, 0);
        let mut total = 0usize;
        let mut et = 0.0;
        for i in 0..20 {
            let x0 = 200 + i * 9;
            for row in 300..316 {
                for col in x0..x0 + 8 {
                    f.y[row * w + col] = if (row + col) % 3 == 0 { 235 } else { 16 };
                }
            }
            let t = Instant::now();
            enc.encode(&f, false, 1000 + i as u64 * 16, &mut buf).unwrap();
            et += t.elapsed().as_secs_f64() * 1000.0;
            total += buf.len();
            let _ = dec.decode(&buf);
        }
        println!(
            "  타이핑 20프레임: 평균 {:>5.2} KB/프레임  인코딩 {:.1}ms",
            total as f64 / 20.0 / 1024.0,
            et / 20.0
        );
        let mut kt = Vec::new();
        for i in 0..3 {
            let t = Instant::now();
            let key = enc.encode(&img, true, 5000 + i * 16, &mut buf).unwrap();
            kt.push(format!("{:.1}ms/{}KB{}", t.elapsed().as_secs_f64() * 1000.0, buf.len() / 1024, if key { "" } else { "(P?)" }));
            let _ = dec.decode(&buf);
        }
        println!("  재요청 키프레임 3회: {}", kt.join(", "));
    }
    println!("\n디코딩 결과 이미지: {}", out_dir.join("bench_frame0.bmp").display());
}
