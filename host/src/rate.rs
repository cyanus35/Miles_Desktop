//! 회선에 맞춰 비트레이트 정하기. 설정의 `bitrate_kbps` 는 상한이 된다.
//!
//! 보낸 프레임이 돌아오는(ACK) 모습만 보고 판단한다.
//! - 프레임이 줄을 서면 회선이 막힌 것이다: 실제로 지나간 양보다 조금 낮게 바로 내린다
//! - 막히지 않았고 비트레이트를 다 쓰고 있으면 올린다. 막힌 뒤에는 한동안 기다렸다가 올린다
//! - 내려도 프레임이 빨라지지 않으면 회선 탓이 아니다(받는 기기가 느림): 되돌리고 한동안 그대로 둔다

use std::time::{Duration, Instant};

/// 이보다 낮추지 않는다 (kbps)
const MIN_KBPS: f64 = 2000.0;
/// 한 번 판단하는 데 필요한 시간과 프레임 수
const WINDOW: Duration = Duration::from_millis(500);
const WINDOW_FRAMES: usize = 8;
/// 이만큼 보낸 것이 없으면 쉬었다가 다시 시작한 것이다
const PAUSE: Duration = Duration::from_millis(200);
/// 빈 회선의 왕복 시간은 이만큼 지나면 새로 잰다
const BASE_AGE: Duration = Duration::from_secs(30);
/// 내린 효과를 볼 수 있는 시간. 더 지나면 화면의 내용이 달라져 비교할 수 없다
const EFFECT: Duration = Duration::from_secs(5);

/// 같은 일이 되풀이될수록 길어지는 기다림
struct Wait {
    until: Option<Instant>,
    first: Duration,
    length: Duration,
}

impl Wait {
    fn new(first: Duration) -> Wait {
        Wait { until: None, first, length: first }
    }

    fn start(&mut self, now: Instant) {
        self.until = Some(now + self.length);
        self.length = (self.length * 2).min(Duration::from_secs(300));
    }

    fn active(&self, now: Instant) -> bool {
        self.until.is_some_and(|t| now < t)
    }

    /// 다음 기다림은 처음부터 다시 짧게
    fn reset(&mut self) {
        self.length = self.first;
    }
}

#[derive(Clone, Copy)]
struct Sample {
    /// 보낸 뒤 ACK 까지 (초)
    rtt: f64,
    /// 그 가운데 앞 프레임의 ACK 가 온 뒤의 시간 (초)
    busy: f64,
    bytes: f64,
}

/// 프레임이 지나간 모습: 한 장의 크기(바이트)와 1초에 지나갈 수 있는 장수
#[derive(Clone, Copy)]
struct Flow {
    size: f64,
    pace: f64,
}

pub struct Bitrate {
    max: f64,
    now: f64,
    /// 최대 속도로 보낼 때의 프레임 간격 (초)
    interval: f64,
    /// 왕복 시간이 빈 회선보다 이만큼 길면 줄을 선 것이다 (초)
    queue_limit: f64,
    /// 빈 회선에서 가장 빨리 돌아온 프레임과 그 시각
    base: Option<(Sample, Instant)>,
    last_ack: Option<Instant>,
    changed_at: Option<Instant>,
    samples: Vec<Sample>,
    since: Option<Instant>,
    /// 마지막으로 내리기 전의 비트레이트와 모습, 내린 시각
    before: Option<(f64, Flow, Instant)>,
    /// 마지막으로 막혔을 때 지나간 양 (kbps)
    ceiling: f64,
    /// 막힌 뒤 올리지 않고 기다리는 중
    no_rise: Wait,
    /// 회선 탓이 아니어서 내리지 않는 중
    no_cut: Wait,
}

impl Bitrate {
    pub fn new(max_kbps: u32, fps: u32, max_inflight: usize) -> Bitrate {
        let interval = 1.0 / fps.max(1) as f64;
        Bitrate {
            max: max_kbps as f64,
            now: max_kbps as f64,
            interval,
            // 막히면 허용한 만큼 줄을 서고(보통 3장), 막히지 않으면 한 장 간격 안에 돌아온다. 그 가운데를 기준으로 한다
            queue_limit: interval * (max_inflight.clamp(1, 3) as f64 + 1.0) / 2.0,
            base: None,
            last_ack: None,
            changed_at: None,
            samples: Vec::new(),
            since: None,
            before: None,
            ceiling: 0.0,
            no_rise: Wait::new(Duration::from_secs(5)),
            no_cut: Wait::new(Duration::from_secs(10)),
        }
    }

    /// 지금 쓸 비트레이트
    pub fn kbps(&self) -> u32 {
        self.now as u32
    }

    /// `sent` 에 보낸 프레임의 ACK 가 `now` 에 왔다
    pub fn acked(&mut self, sent: Instant, bytes: usize, now: Instant) {
        let secs = |from: Instant| now.saturating_duration_since(from).as_secs_f64();
        let rtt = secs(sent);
        // 앞 프레임이 다 지나간 시각
        let free = self.last_ack.map_or(sent, |t| t.max(sent));
        let sample = Sample { rtt, busy: secs(free), bytes: bytes as f64 };
        let old = |at: Instant| now.saturating_duration_since(at) > BASE_AGE;
        if free == sent && self.base.is_none_or(|(best, at)| rtt <= best.rtt || old(at)) {
            self.base = Some((sample, now));
        }
        if self.last_ack.is_some_and(|t| sent.saturating_duration_since(t) > PAUSE) {
            self.samples.clear();
        }
        self.last_ack = Some(now);
        if self.changed_at.is_some_and(|t| sent < t) {
            return; // 예전 비트레이트로 만든 프레임
        }
        if self.samples.is_empty() {
            self.since = Some(free);
        }
        self.samples.push(sample);
        if self.samples.len() >= WINDOW_FRAMES && self.since.is_some_and(|t| now.saturating_duration_since(t) >= WINDOW) {
            let samples = std::mem::take(&mut self.samples);
            self.judge(samples, now);
        }
    }

    fn judge(&mut self, mut s: Vec<Sample>, now: Instant) {
        s.sort_by(|a, b| a.rtt.total_cmp(&b.rtt));
        let rtt = s[s.len() / 2].rtt;
        // 가장 오래 걸린 넷 중 하나는 뺀다: 키 프레임 한 장이나 잠깐 끊긴 무선에 흔들리지 않도록
        s.sort_by(|a, b| a.busy.total_cmp(&b.busy));
        s.truncate(s.len() - s.len() / 4);
        let n = s.len() as f64;
        let busy = s.iter().map(|s| s.busy).sum::<f64>().max(1e-6);
        let bytes = s.iter().map(|s| s.bytes).sum::<f64>();
        let flow = Flow { size: bytes / n, pace: n / busy };
        // 줄을 선 시간 = 왕복 시간 - 빈 회선의 왕복 시간. 그것을 잰 프레임이 크면 그 크기만큼 지나가는 데 든 시간은 뺀다
        let queue = rtt - self.base.map_or(0.0, |(b, _)| (b.rtt - b.bytes * busy / bytes.max(1.0)).max(0.0));
        // 지금 비트레이트에서 한 장에 쓸 수 있는 크기
        let budget = self.now * 125.0 * self.interval;
        let before = self.before.take().filter(|(_, _, at)| now.saturating_duration_since(*at) < EFFECT);

        if queue <= self.queue_limit {
            if before.is_some() {
                self.no_cut.reset(); // 내린 것이 효과가 있었다
            }
            if flow.size > budget * 0.6 && self.now < self.max && !self.no_rise.active(now) {
                self.set((self.now * 1.15).min(self.max), now);
            }
            return;
        }
        if let Some((kbps, old, _)) = before {
            let smaller = old.size / flow.size;
            if smaller > 1.1 && flow.pace < old.pace * (1.0 + (smaller - 1.0) / 2.0) {
                self.no_cut.start(now);
                self.set(kbps, now);
                return;
            }
        }
        // 한 장이 이미 정한 크기를 훌쩍 넘으면 가장 낮은 화질까지 간 것이라 더 내려도 작아지지 않는다
        if self.no_cut.active(now) || flow.size > budget * 2.0 {
            return;
        }
        let through = bytes / busy / 125.0;
        let to = (through.min(self.now) * 0.85).max(MIN_KBPS);
        if to < self.now {
            if (through / self.ceiling - 1.0).abs() > 0.25 {
                self.no_rise.reset(); // 지난번과 다른 높이에서 막혔다
            }
            self.ceiling = through;
            self.no_rise.start(now);
            self.before = Some((self.now, flow, now));
            self.set(to, now);
        }
    }

    fn set(&mut self, kbps: f64, now: Instant) {
        self.now = kbps;
        self.changed_at = Some(now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    const MAX: u32 = 20_000;

    #[derive(Clone, Copy)]
    struct Link {
        kbps: f64,
        rtt_ms: f64,
        /// 받는 기기가 한 장을 처리하는 시간
        decode_ms: f64,
    }

    impl Link {
        fn new(kbps: f64, rtt_ms: f64) -> Link {
            Link { kbps, rtt_ms, decode_ms: 2.0 }
        }
    }

    /// 60fps 로 계속 움직이는 화면을 보낸다. 1초마다 (비트레이트, 보낸 프레임 수, 평균 왕복 ms)
    struct Sim {
        rate: Bitrate,
        start: Instant,
        /// 가장 낮은 화질에서도 한 장이 이보다 작아지지 않는다 (바이트)
        min_size: f64,
        t: f64,
        line_free: f64,
        decoder_free: f64,
        inflight: VecDeque<(f64, f64, usize)>, // 보낸 시각, ACK 시각, 크기
        frames: u32,
    }

    impl Sim {
        fn new() -> Sim {
            Sim {
                rate: Bitrate::new(MAX, 60, 3),
                start: Instant::now(),
                min_size: 0.0,
                t: 0.0,
                line_free: 0.0,
                decoder_free: 0.0,
                inflight: VecDeque::new(),
                frames: 0,
            }
        }

        fn at(&self, t: f64) -> Instant {
            self.start + Duration::from_secs_f64(t)
        }

        /// `until` 초까지의 ACK 를 받는다
        fn receive(&mut self, until: f64, rtts: &mut Vec<f64>) {
            while let Some(&(sent, ack, bytes)) = self.inflight.front().filter(|f| f.1 <= until) {
                self.inflight.pop_front();
                self.rate.acked(self.at(sent), bytes, self.at(ack));
                rtts.push((ack - sent) * 1000.0);
            }
        }

        fn frame(&mut self, bytes: f64, link: Link, rtts: &mut Vec<f64>) {
            if self.inflight.len() >= 3 {
                self.t = self.t.max(self.inflight[self.inflight.len() - 3].1);
            }
            self.receive(self.t, rtts);
            let sent = self.t;
            self.line_free = self.line_free.max(sent) + bytes / (link.kbps * 125.0);
            self.decoder_free = self.decoder_free.max(self.line_free + link.rtt_ms / 2000.0) + link.decode_ms / 1000.0;
            self.inflight.push_back((sent, self.decoder_free + link.rtt_ms / 2000.0, bytes as usize));
            self.frames += 1;
        }

        fn run(&mut self, secs: u32, link: Link) -> Vec<(u32, u32, f64)> {
            self.run_with(secs, |_| link)
        }

        fn run_with(&mut self, secs: u32, link: impl Fn(f64) -> Link) -> Vec<(u32, u32, f64)> {
            let mut out = Vec::new();
            for _ in 0..secs {
                let (end, first) = (self.t.floor() + 1.0, self.frames);
                let mut rtts = Vec::new();
                while self.t < end {
                    // 크기는 정한 값 둘레에서 들쭉날쭉하다
                    let wobble = [1.0, 0.7, 1.3, 0.9, 1.1, 0.6, 1.4][self.frames as usize % 7];
                    let bytes = (self.rate.kbps() as f64 * 125.0 / 60.0 * wobble).max(self.min_size);
                    self.frame(bytes, link(self.t), &mut rtts);
                    self.t += 1.0 / 60.0;
                }
                let mean = rtts.iter().sum::<f64>() / rtts.len().max(1) as f64;
                out.push((self.rate.kbps(), self.frames - first, mean));
            }
            out
        }

        /// 멈춘 화면: 한참 뒤에 작은 프레임 하나
        fn rest(&mut self, secs: f64, link: Link) {
            self.t += secs;
            self.frame(500.0, link, &mut Vec::new());
            self.t += 0.1;
        }
    }

    #[test]
    fn stays_at_the_top_on_a_good_line() {
        for link in [Link::new(100_000.0, 4.0), Link::new(30_000.0, 15.0), Link::new(100_000.0, 150.0)] {
            let mut s = Sim::new();
            s.rest(0.0, link);
            assert!(s.run(30, link).iter().all(|r| r.0 == MAX), "{} kbps {} ms", link.kbps, link.rtt_ms);
        }
    }

    #[test]
    fn slow_line_gets_smaller_frames_instead_of_a_queue() {
        for kbps in [4_000.0, 8_000.0, 15_000.0] {
            let link = Link::new(kbps, 10.0);
            let mut s = Sim::new();
            s.rest(0.0, link);
            let r = s.run(60, link);
            // 몇 초 안에 자리를 잡고, 그 뒤로는 거의 늘 60fps 에 줄을 서지 않는다
            let good = |r: &(u32, u32, f64)| r.1 >= 57 && r.2 < 40.0 && (r.0 as f64) > kbps * 0.6 && (r.0 as f64) < kbps * 1.15;
            assert!(r[4..].iter().filter(|r| good(r)).count() >= 50, "{kbps}: {r:?}");
        }
    }

    #[test]
    fn connecting_while_a_video_plays() {
        // 작은 프레임이 한 번도 없이 큰 키 프레임 뒤로 계속 움직인다
        let link = Link::new(8_000.0, 10.0);
        let mut s = Sim::new();
        s.frame(250_000.0, link, &mut Vec::new());
        let r = s.run(10, link);
        assert!(r[3..].iter().all(|r| r.0 < 10_000 && r.1 >= 55), "{r:?}");
    }

    #[test]
    fn comes_back_when_the_line_does() {
        let (good, bad) = (Link::new(60_000.0, 8.0), Link::new(5_000.0, 8.0));
        let mut s = Sim::new();
        s.rest(0.0, good);
        let r = s.run_with(60, |t| if (10.0..20.0).contains(&t) { bad } else { good });
        assert!(r[..9].iter().all(|r| r.0 == MAX));
        assert!(r[12..19].iter().all(|r| r.0 < 6_000), "{r:?}");
        assert!(r[45..].iter().all(|r| r.0 == MAX), "{r:?}");
    }

    #[test]
    fn short_dropouts_do_not_hurt() {
        // 3초마다 0.3초씩 끊기는 무선
        let mut s = Sim::new();
        let link = Link::new(60_000.0, 6.0);
        s.rest(0.0, link);
        let r = s.run_with(60, |t| if t % 3.0 < 0.02 { Link { decode_ms: 300.0, ..link } } else { link });
        assert!(r.iter().all(|r| r.0 > MAX * 7 / 10), "{r:?}");
        assert!(r.iter().map(|r| r.0 as f64).sum::<f64>() / 60.0 > MAX as f64 * 0.9, "{r:?}");
    }

    #[test]
    fn a_slow_device_is_not_taken_for_a_slow_line() {
        // 한 장 처리하는 데 25ms 걸리는 기기: 화질을 낮춰도 빨라지지 않는다
        let link = Link { decode_ms: 25.0, ..Link::new(100_000.0, 4.0) };
        let mut s = Sim::new();
        s.rest(0.0, Link::new(100_000.0, 4.0));
        let r = s.run(120, link);
        assert!(r.iter().filter(|r| r.0 == MAX).count() > 105, "{r:?}");
    }

    #[test]
    fn frames_that_cannot_shrink_do_not_drag_it_down() {
        let link = Link::new(8_000.0, 10.0);
        let mut s = Sim::new();
        s.min_size = 60_000.0;
        s.rest(0.0, link);
        assert!(s.run(30, link).iter().all(|r| r.0 > 5_000));
    }

    #[test]
    fn small_changes_do_not_raise_it() {
        let link = Link::new(4_000.0, 10.0);
        let mut s = Sim::new();
        s.rest(0.0, link);
        s.run(5, link);
        let low = s.rate.kbps();
        assert!(low < 4_500);
        // 글자를 입력하는 정도의 변화
        for _ in 0..600 {
            s.frame(800.0, link, &mut Vec::new());
            s.t += 0.12;
        }
        assert_eq!(s.rate.kbps(), low);
    }

    #[test]
    fn limits() {
        let link = Link::new(500.0, 10.0);
        let mut s = Sim::new();
        s.rest(0.0, link);
        assert_eq!(s.run(30, link).last().unwrap().0, MIN_KBPS as u32);
        // 상한이 그보다 낮으면 상한 그대로
        assert_eq!(Bitrate::new(800, 60, 3).kbps(), 800);
    }
}
