//! 소리 전송: 이 컴퓨터에서 나는 소리 → Opus → 접속한 기기.
//!
//! - 접속한 기기가 소리를 받겠다고 할 때만 캡처한다 (`Ping { audio: true }`)
//! - 조용할 때는 아무것도 보내지 않는다. 소리가 끝나면 빈 메시지를 한 번 보내 끝났다고 알린다
//! - 회선이 밀리면 소리를 버린다 (나중에 한꺼번에 늦게 들리지 않도록)

use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

use miles_common::audio::{Encoder, CHANNELS, PACKET_SAMPLES, SAMPLE_RATE};
use miles_common::log;
use miles_common::proto::HostMsg;

use crate::platform::audio::AudioCapture;
use crate::platform::sys;
use crate::session::Shared;

/// 이보다 작은 소리는 무음으로 본다 (약 -100dB)
const SILENCE: f32 = 1e-5;
/// 무음이 이만큼(20ms 단위) 이어지면 전송을 멈춘다
const QUIET_PACKETS: u32 = 15;
/// 소리 장치에서 이만큼 아무것도 오지 않으면 소리가 끝난 것 (윈도우는 재생 중인 프로그램이 없으면 데이터가 없다)
const NO_DATA: Duration = Duration::from_millis(300);

#[derive(Debug, PartialEq, Eq)]
enum Step {
    Send,
    /// 소리가 끝났다고 알리고 멈춘다
    End,
    Skip,
}

/// 소리가 날 때만 보내기
#[derive(Default)]
struct Gate {
    sending: bool,
    quiet: u32,
}

impl Gate {
    fn packet(&mut self, pcm: &[f32]) -> Step {
        if pcm.iter().any(|s| s.abs() > SILENCE) {
            self.sending = true;
            self.quiet = 0;
            return Step::Send;
        }
        self.quiet += 1;
        if self.sending && self.quiet < QUIET_PACKETS {
            return Step::Send;
        }
        self.end()
    }

    fn end(&mut self) -> Step {
        if std::mem::take(&mut self.sending) {
            Step::End
        } else {
            Step::Skip
        }
    }
}

pub fn run(sh: Arc<Shared>, kbps: u32) {
    sys::boost_thread();
    let mut enc = match Encoder::new(kbps) {
        Ok(e) => e,
        Err(e) => {
            log!("{e}");
            return;
        }
    };
    let mut cap: Option<AudioCapture> = None;
    let mut gate = Gate::default();
    let mut pcm: Vec<f32> = Vec::new();
    let mut last_data = Instant::now();
    let mut retry_at = Instant::now();
    // 소리 캡처를 열지 못한 이유와 이어서 실패한 횟수
    let mut failed = (String::new(), 0u32);
    // 로그용: 캡처한 샘플 수, 보낸 패킷 수
    let (mut captured, mut sent) = (0usize, 0usize);
    let end = || HostMsg::Audio { data: Vec::new() }.encode();

    while !sh.stop.load(Ordering::Relaxed) {
        if !sh.audio_on.load(Ordering::Relaxed) {
            // 기기에서 소리를 꺼 두었으면 캡처도 하지 않는다
            cap = None;
            pcm.clear();
            if gate.end() == Step::End {
                sh.send_audio(end(), true);
            }
            std::thread::sleep(Duration::from_millis(100));
            continue;
        }
        let Some(c) = cap.as_mut() else {
            if Instant::now() < retry_at {
                std::thread::sleep(Duration::from_millis(100));
                continue;
            }
            match AudioCapture::open() {
                Ok(c) => {
                    log!("소리 전송 준비됨: {}", c.name);
                    failed.1 = 0;
                    last_data = Instant::now();
                    cap = Some(c);
                }
                Err(e) => {
                    failed = if failed.0 == e { (e, failed.1 + 1) } else { (e, 1) };
                    // 맥은 화면이 와야 권한이 있는지 알 때가 있어서 첫 시도는 실패할 수 있다: 두 번째부터 알린다
                    if failed.1 == 2 {
                        log!("소리를 보낼 수 없습니다: {}", failed.0);
                    }
                    retry_at = Instant::now() + Duration::from_secs(if failed.1 == 1 { 1 } else { 3 });
                }
            }
            continue;
        };
        let before = pcm.len();
        if let Err(e) = c.read(&mut pcm) {
            // 출력 장치가 바뀌었거나 빠짐: 새 장치로 다시 연다
            log!("소리 캡처를 다시 시작합니다: {e}");
            cap = None;
            pcm.clear();
            if gate.end() == Step::End {
                sh.send_audio(end(), true);
            }
            retry_at = Instant::now() + Duration::from_millis(200);
            continue;
        }
        captured += pcm.len() - before;
        if pcm.len() > before {
            last_data = Instant::now();
        } else if last_data.elapsed() > NO_DATA {
            pcm.clear();
            if gate.end() == Step::End {
                sh.send_audio(end(), true);
            }
        }
        let mut used = 0;
        for packet in pcm.chunks_exact(PACKET_SAMPLES) {
            used += PACKET_SAMPLES;
            match gate.packet(packet) {
                Step::Skip => {}
                Step::End => sh.send_audio(end(), true),
                Step::Send => match enc.encode(packet) {
                    Ok(data) => {
                        if sent == 0 {
                            log!("소리를 보내기 시작했습니다");
                        }
                        sent += 1;
                        sh.send_audio(HostMsg::Audio { data: data.to_vec() }.encode(), false);
                    }
                    Err(e) => log!("{e}"),
                },
            }
        }
        pcm.drain(..used);
    }
    if captured > 0 {
        let secs = |samples: usize| samples / CHANNELS / SAMPLE_RATE as usize;
        log!("소리 전송 통계: 캡처 {}초, 보냄 {}초", secs(captured), secs(sent * PACKET_SAMPLES));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sends_only_while_there_is_sound() {
        let quiet = vec![0.0f32; PACKET_SAMPLES];
        let mut loud = quiet.clone();
        loud[100] = 0.2;
        let mut g = Gate::default();
        assert_eq!(g.packet(&quiet), Step::Skip);
        assert_eq!(g.packet(&loud), Step::Send);
        // 잠깐 조용한 건 그대로 보내고, 오래 조용하면 끝났다고 한 번만 알린다
        let steps: Vec<Step> = (0..QUIET_PACKETS + 5).map(|_| g.packet(&quiet)).collect();
        assert_eq!(steps.iter().filter(|s| **s == Step::Send).count() as u32, QUIET_PACKETS - 1);
        assert_eq!(steps.iter().filter(|s| **s == Step::End).count(), 1);
        assert_eq!(steps.last(), Some(&Step::Skip));
        assert_eq!(g.packet(&loud), Step::Send);
        assert_eq!(g.end(), Step::End);
        assert_eq!(g.end(), Step::Skip);
    }
}
