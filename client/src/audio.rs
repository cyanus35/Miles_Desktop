//! 소리 재생: 받은 Opus 패킷 → 해제 → 짧은 버퍼 → 이 기기의 기본 출력 장치.
//!
//! 네트워크로 오는 소리는 간격이 고르지 않으므로 조금(60ms) 모았다가 재생한다.
//! 끊기면 버퍼를 조금씩 늘리고, 한동안 괜찮으면 다시 줄인다. 두 컴퓨터의 소리 장치는 속도가
//! 아주 조금씩 다르므로, 버퍼가 천천히 늘거나 줄면 재생 속도를 0.4% 바꿔 맞춘다 (귀로는 알 수 없음).

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use miles_common::audio::{Decoder, SAMPLE_RATE};
use miles_common::log;

const fn ms(v: usize) -> usize {
    v * SAMPLE_RATE as usize / 1000
}

const MIN_TARGET: usize = ms(60);
const MAX_TARGET: usize = ms(240);
/// 목표보다 이만큼 더 밀리면 (네트워크가 멈췄다 한꺼번에 온 경우) 바로 따라잡는다
const JUMP: usize = ms(200);
/// 소리가 시작하거나 끊길 때 '툭' 소리가 나지 않도록 크기를 바꾸는 길이
const FADE: usize = ms(4);
/// 이만큼 끊기지 않고 재생하면 버퍼를 줄여 본다
const CALM: usize = ms(20_000);

/// 받은 소리를 잠깐 모아 두는 버퍼 (샘플 하나 = [왼쪽, 오른쪽])
pub struct Jitter {
    buf: VecDeque<[f32; 2]>,
    playing: bool,
    /// 호스트가 소리가 끝났다고 알림: 남은 것을 마저 재생하고 멈춘다 (끊긴 것이 아님)
    ended: bool,
    target: usize,
    /// 버퍼에 쌓인 양의 평균 (순간적인 출렁임 무시)
    average: f64,
    /// 다음에 읽을 위치의 소수 부분 (0..1)
    frac: f64,
    speed: f64,
    gain: f32,
    calm: usize,
    /// 통계: 끊긴 횟수, 재생한 샘플 수
    pub gaps: u64,
    pub played: u64,
}

impl Default for Jitter {
    fn default() -> Self {
        Jitter {
            buf: VecDeque::new(),
            playing: false,
            ended: false,
            target: MIN_TARGET,
            average: 0.0,
            frac: 0.0,
            speed: 1.0,
            gain: 0.0,
            calm: 0,
            gaps: 0,
            played: 0,
        }
    }
}

impl Jitter {
    /// 받은 소리 (L, R, L, R …)
    pub fn push(&mut self, pcm: &[f32]) {
        self.ended = false;
        self.buf.extend(pcm.chunks_exact(2).map(|s| [s[0], s[1]]));
        if self.buf.len() > self.target + JUMP {
            self.buf.drain(..self.buf.len() - self.target);
            self.average = self.target as f64;
            // 이어지지 않는 곳이므로 작은 소리부터 다시
            self.gain = 0.0;
        }
    }

    pub fn end(&mut self) {
        self.ended = true;
    }

    pub fn clear(&mut self) {
        self.buf.clear();
        self.playing = false;
        self.ended = true;
    }

    /// 재생할 것이 있거나 곧 있을지
    pub fn active(&self) -> bool {
        self.playing || !self.buf.is_empty()
    }

    fn adjust_speed(&mut self) {
        self.average += (self.buf.len() as f64 - self.average) * 0.02;
        let (avg, target) = (self.average, self.target as f64);
        let slack = ms(25) as f64;
        self.speed = if self.ended {
            1.0
        } else if avg > target + slack {
            1.004
        } else if avg < target - slack {
            0.996
        } else if (self.speed > 1.0 && avg <= target) || (self.speed < 1.0 && avg >= target) {
            1.0
        } else {
            self.speed
        };
        if self.speed == 1.0 {
            self.frac = 0.0;
        }
    }

    /// 출력 장치에 넣을 소리 (L, R, L, R …). 모자라면 무음으로 채운다.
    pub fn pull(&mut self, out: &mut [f32]) {
        if !self.playing {
            if self.buf.len() >= self.target || (self.ended && !self.buf.is_empty()) {
                self.playing = true;
                self.average = self.buf.len() as f64;
                self.speed = 1.0;
                self.frac = 0.0;
                self.gain = 0.0;
            } else {
                out.fill(0.0);
                return;
            }
        }
        self.adjust_speed();
        for o in out.chunks_exact_mut(2) {
            if !self.playing || self.buf.len() < 2 {
                if self.playing {
                    self.stop();
                }
                o.fill(0.0);
                continue;
            }
            let (a, b, f) = (self.buf[0], self.buf[1], self.frac as f32);
            self.gain = (self.gain + 1.0 / FADE as f32).min(1.0);
            let g = self.gain.min(self.buf.len() as f32 / FADE as f32);
            o[0] = (a[0] + (b[0] - a[0]) * f) * g;
            o[1] = (a[1] + (b[1] - a[1]) * f) * g;
            self.frac += self.speed;
            while self.frac >= 1.0 {
                self.frac -= 1.0;
                self.buf.pop_front();
            }
            self.played += 1;
            self.calm += 1;
        }
        if self.calm > CALM {
            self.calm = 0;
            self.target = self.target.saturating_sub(ms(10)).max(MIN_TARGET);
        }
    }

    fn stop(&mut self) {
        self.playing = false;
        self.calm = 0;
        if !self.ended {
            // 소리가 나던 중에 데이터가 늦음: 다음부터는 조금 더 모았다가 재생
            self.gaps += 1;
            self.target = (self.target + ms(20)).min(MAX_TARGET);
        }
        self.buf.clear();
    }
}

/// 네트워크 스레드와 재생 스레드가 함께 쓰는 버퍼
#[derive(Default)]
pub struct Shared {
    jitter: Mutex<Jitter>,
    wake: Condvar,
    pub quit: AtomicBool,
}

impl Shared {
    pub fn pull(&self, out: &mut [f32]) {
        self.jitter.lock().unwrap().pull(out);
    }

    fn active(&self) -> bool {
        self.jitter.lock().unwrap().active()
    }

    /// 재생할 소리가 올 때까지 기다린다. 프로그램이 끝나면 false
    fn wait_for_sound(&self) -> bool {
        let mut j = self.jitter.lock().unwrap();
        while !j.active() && !self.quit.load(Ordering::Relaxed) {
            j = self.wake.wait_timeout(j, Duration::from_millis(500)).unwrap().0;
        }
        !self.quit.load(Ordering::Relaxed)
    }
}

/// 소리가 한동안 없으면 출력 장치를 놓아 준다 (장치를 계속 잡고 있으면 절전을 막을 수 있음)
const RELEASE_AFTER: Duration = Duration::from_secs(5);

/// 재생 스레드: 소리가 오면 장치를 열고, 한동안 조용하면 닫는다
fn play_loop(sh: Arc<Shared>) {
    let mut last_error = String::new();
    while sh.wait_for_sound() {
        let mut idle_since = None;
        let keep = || {
            if sh.quit.load(Ordering::Relaxed) {
                return false;
            }
            if sh.active() {
                idle_since = None;
                return true;
            }
            idle_since.get_or_insert_with(std::time::Instant::now).elapsed() < RELEASE_AFTER
        };
        match output::play(&sh, keep) {
            Ok(()) => last_error.clear(),
            Err(e) => {
                // 장치가 바뀌었거나 없음: 잠시 뒤 다시 연다
                if e != last_error {
                    log!("소리 재생: {e}");
                    last_error = e;
                }
                std::thread::sleep(Duration::from_millis(300));
                sh.jitter.lock().unwrap().clear();
            }
        }
    }
}

#[cfg(target_os = "macos")]
use crate::mac::audio as output;
#[cfg(windows)]
use crate::win_audio as output;
#[cfg(not(any(windows, target_os = "macos")))]
mod output {
    pub fn play(_: &super::Shared, _: impl FnMut() -> bool) -> Result<(), String> {
        Err("이 운영체제에서는 소리를 재생하지 않습니다".into())
    }
}

/// 네트워크 스레드가 들고 있는 쪽
pub struct Player {
    decoder: Option<Decoder>,
    shared: Arc<Shared>,
    pub packets: u64,
}

impl Player {
    pub fn new() -> Self {
        let decoder = Decoder::new().map_err(|e| log!("{e}")).ok();
        let shared = Arc::new(Shared::default());
        let sh = shared.clone();
        let _ = std::thread::Builder::new().name("audio".into()).spawn(move || play_loop(sh));
        Player { decoder, shared, packets: 0 }
    }

    /// 호스트가 보낸 패킷 하나 (빈 데이터 = 소리가 끝남)
    pub fn packet(&mut self, data: &[u8]) {
        if data.is_empty() {
            self.shared.jitter.lock().unwrap().end();
            return;
        }
        let Some(dec) = &mut self.decoder else { return };
        self.packets += 1;
        if let Ok(pcm) = dec.decode(data) {
            self.shared.jitter.lock().unwrap().push(pcm);
            self.shared.wake.notify_all();
        }
    }

    /// 소리를 껐거나 연결이 끊김
    pub fn clear(&mut self) {
        self.shared.jitter.lock().unwrap().clear();
    }

    /// (끊긴 횟수, 재생한 시간(초), 지금 버퍼 목표(ms))
    pub fn stats(&self) -> (u64, f64, usize) {
        let j = self.shared.jitter.lock().unwrap();
        (j.gaps, j.played as f64 / SAMPLE_RATE as f64, j.target * 1000 / SAMPLE_RATE as usize)
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.shared.quit.store(true, Ordering::Relaxed);
        self.shared.wake.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PACKET: usize = ms(20);

    /// 이어지는 사인파 패킷 (끊기거나 튀면 바로 드러난다)
    struct Tone(usize);
    impl Tone {
        fn packet(&mut self) -> Vec<f32> {
            let start = self.0;
            self.0 += PACKET;
            (start..self.0)
                .flat_map(|i| {
                    let v = (std::f64::consts::TAU * 300.0 * i as f64 / SAMPLE_RATE as f64).sin() as f32 * 0.5;
                    [v, v]
                })
                .collect()
        }
    }

    /// 옆 샘플과의 차이 중 가장 큰 값
    fn biggest_step(x: &[f32]) -> f32 {
        x.chunks_exact(2).zip(x.chunks_exact(2).skip(1)).map(|(a, b)| (a[0] - b[0]).abs()).fold(0.0, f32::max)
    }

    /// 300Hz, 크기 0.5 사인파의 샘플 사이 최대 차이 (약간의 여유)
    const SMOOTH: f32 = 0.5 * 0.0393 * 1.15;

    #[test]
    fn steady_stream_plays_smoothly() {
        let (mut j, mut t, mut all) = (Jitter::default(), Tone(0), Vec::new());
        for _ in 0..500 {
            j.push(&t.packet());
            for _ in 0..2 {
                let mut out = vec![0.0; ms(10) * 2];
                j.pull(&mut out);
                all.extend(out);
            }
        }
        assert_eq!(j.gaps, 0);
        assert!(biggest_step(&all) < SMOOTH, "{}", biggest_step(&all));
        // 시작할 때 모으는 시간을 빼면 모두 재생
        assert!(j.played as usize > 498 * PACKET - MIN_TARGET, "{}", j.played);
    }

    #[test]
    fn clock_drift_does_not_build_up() {
        // 호스트 쪽 시계가 0.1% 빠르거나 느림: 10분
        for (num, den) in [(1001, 1000), (999, 1000)] {
            let (mut j, mut t) = (Jitter::default(), Tone(0));
            let (mut sent, mut worst) = (0usize, 0usize);
            let mut out = vec![0.0; ms(10) * 2];
            for k in 0..60_000usize {
                while sent * PACKET * den < k * ms(10) * num {
                    j.push(&t.packet());
                    sent += 1;
                }
                j.pull(&mut out);
                worst = worst.max(j.buf.len());
                assert!(biggest_step(&out) < SMOOTH, "{num}/{den} k={k} {}", biggest_step(&out));
            }
            assert_eq!(j.gaps, 0, "{num}/{den}");
            assert!(worst < ms(140), "{num}/{den}: {worst}");
        }
    }

    #[test]
    fn network_stall_is_recovered() {
        let (mut j, mut t) = (Jitter::default(), Tone(0));
        let mut out = vec![0.0; ms(20) * 2];
        for _ in 0..50 {
            j.push(&t.packet());
            j.pull(&mut out);
        }
        // 1초 동안 멈췄다가 한꺼번에 도착
        let mut late = Vec::new();
        for _ in 0..50 {
            late.push(t.packet());
            j.pull(&mut out);
        }
        assert_eq!(j.gaps, 1);
        assert!(j.target > MIN_TARGET);
        for p in late {
            j.push(&p);
        }
        // 1초 늦게 재생하지 않고 바로 따라잡는다
        assert!(j.buf.len() <= j.target + JUMP, "{}", j.buf.len());
    }

    #[test]
    fn end_of_sound_is_not_a_gap() {
        let (mut j, mut t) = (Jitter::default(), Tone(0));
        let mut out = vec![0.0; ms(20) * 2];
        // 버퍼 목표(60ms)보다 짧은 소리도 끝났다고 하면 재생한다
        j.push(&t.packet());
        j.pull(&mut out);
        assert!(out.iter().all(|s| *s == 0.0));
        j.end();
        j.pull(&mut out);
        assert!(out.iter().any(|s| *s != 0.0));
        j.pull(&mut out);
        assert_eq!((j.gaps, j.active()), (0, false));
    }
}
