//! 소리 압축/해제 (Opus). 호스트가 [`Encoder`], 클라이언트가 [`Decoder`] 를 쓴다.
//!
//! 주고받는 소리는 항상 48kHz 스테레오 f32 (L, R, L, R …) 이고 패킷 하나가 20ms 다.

use unsafe_libopus as opus;

pub const SAMPLE_RATE: u32 = 48_000;
pub const CHANNELS: usize = 2;
/// 패킷 하나의 길이 (채널당 샘플 수, 20ms)
pub const PACKET_FRAMES: usize = 960;
/// 패킷 하나의 f32 개수
pub const PACKET_SAMPLES: usize = PACKET_FRAMES * CHANNELS;

/// Opus 패킷 하나가 담을 수 있는 최대 길이 (120ms)
const MAX_FRAMES: usize = 5760;

pub struct Encoder {
    st: *mut opus::OpusEncoder,
    out: Vec<u8>,
}

// SAFETY: 상태는 이 구조체만 갖고 있고 &mut 로만 쓴다
unsafe impl Send for Encoder {}

impl Encoder {
    pub fn new(kbps: u32) -> Result<Self, String> {
        let mut err = 0i32;
        let st = unsafe {
            opus::opus_encoder_create(SAMPLE_RATE as i32, CHANNELS as i32, opus::OPUS_APPLICATION_AUDIO, &mut err)
        };
        if st.is_null() || err != opus::OPUS_OK {
            return Err(format!("Opus 인코더 생성 실패 ({err})"));
        }
        let bps = (kbps.clamp(16, 510) * 1000) as i32;
        unsafe {
            opus::opus_encoder_ctl!(st, opus::OPUS_SET_BITRATE_REQUEST, bps);
            opus::opus_encoder_ctl!(st, opus::OPUS_SET_COMPLEXITY_REQUEST, 5i32);
        }
        Ok(Encoder { st, out: vec![0; 4000] })
    }

    /// 20ms(`PACKET_SAMPLES` 개)를 패킷 하나로
    pub fn encode(&mut self, pcm: &[f32]) -> Result<&[u8], String> {
        assert_eq!(pcm.len(), PACKET_SAMPLES);
        let n = unsafe {
            opus::opus_encode_float(
                self.st,
                pcm.as_ptr(),
                PACKET_FRAMES as i32,
                self.out.as_mut_ptr(),
                self.out.len() as i32,
            )
        };
        if n < 0 {
            return Err(format!("소리 압축 실패 ({n})"));
        }
        Ok(&self.out[..n as usize])
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        unsafe { opus::opus_encoder_destroy(self.st) };
    }
}

pub struct Decoder {
    st: *mut opus::OpusDecoder,
    out: Vec<f32>,
}

// SAFETY: Encoder 와 같다
unsafe impl Send for Decoder {}

impl Decoder {
    pub fn new() -> Result<Self, String> {
        let mut err = 0i32;
        let st = unsafe { opus::opus_decoder_create(SAMPLE_RATE as i32, CHANNELS as i32, &mut err) };
        if st.is_null() || err != opus::OPUS_OK {
            return Err(format!("Opus 디코더 생성 실패 ({err})"));
        }
        Ok(Decoder { st, out: vec![0.0; MAX_FRAMES * CHANNELS] })
    }

    /// 패킷 하나 → 48kHz 스테레오 f32
    pub fn decode(&mut self, packet: &[u8]) -> Result<&[f32], String> {
        if packet.is_empty() {
            return Ok(&[]);
        }
        let n = unsafe {
            opus::opus_decode_float(
                self.st,
                packet.as_ptr(),
                packet.len() as i32,
                self.out.as_mut_ptr(),
                MAX_FRAMES as i32,
                0,
            )
        };
        if n < 0 {
            return Err(format!("소리 해제 실패 ({n})"));
        }
        Ok(&self.out[..n as usize * CHANNELS])
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        unsafe { opus::opus_decoder_destroy(self.st) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 특정 주파수 성분의 크기 (진폭)
    fn level(x: &[f32], ch: usize, hz: f64) -> f64 {
        let (mut re, mut im) = (0.0, 0.0);
        let n = x.len() / CHANNELS;
        for i in 0..n {
            let p = std::f64::consts::TAU * hz * i as f64 / SAMPLE_RATE as f64;
            re += x[i * CHANNELS + ch] as f64 * p.cos();
            im += x[i * CHANNELS + ch] as f64 * p.sin();
        }
        (re * re + im * im).sqrt() * 2.0 / n as f64
    }

    #[test]
    fn stereo_tone_survives() {
        let mut enc = Encoder::new(128).unwrap();
        let mut dec = Decoder::new().unwrap();
        let mut heard = Vec::new();
        let mut bytes = 0;
        for k in 0..50 {
            // 왼쪽 440Hz, 오른쪽 1000Hz
            let pcm: Vec<f32> = (0..PACKET_FRAMES)
                .flat_map(|i| {
                    let t = (k * PACKET_FRAMES + i) as f64 / SAMPLE_RATE as f64;
                    [440.0, 1000.0].map(|hz| ((std::f64::consts::TAU * hz * t).sin() * 0.5) as f32)
                })
                .collect();
            let packet = enc.encode(&pcm).unwrap().to_vec();
            bytes += packet.len();
            let out = dec.decode(&packet).unwrap();
            assert_eq!(out.len(), PACKET_SAMPLES);
            if k >= 10 {
                heard.extend_from_slice(out);
            }
        }
        assert!((level(&heard, 0, 440.0) - 0.5).abs() < 0.05, "{}", level(&heard, 0, 440.0));
        assert!((level(&heard, 1, 1000.0) - 0.5).abs() < 0.05, "{}", level(&heard, 1, 1000.0));
        assert!(level(&heard, 0, 1000.0) < 0.05, "좌우가 섞임");
        // 1초에 약 128kbps = 16KB
        assert!(bytes < 25_000, "{bytes}");
    }

    #[test]
    fn garbage_is_an_error_not_a_crash() {
        let mut dec = Decoder::new().unwrap();
        assert!(dec.decode(&[]).unwrap().is_empty());
        for len in 1..60usize {
            let junk: Vec<u8> = (0..len).map(|i| (i * 37 + len * 11) as u8).collect();
            let _ = dec.decode(&junk);
        }
    }
}
