//! 회선에 맞춰 비트레이트와, 응답을 기다리지 않고 보낼 프레임 수 정하기. 설정의 `bitrate_kbps` 는 상한이 된다.
//!
//! 보낸 프레임이 돌아오는(ACK) 모습만 보고 판단한다.
//! - 프레임이 줄을 서고, 지나가는 양이 비트레이트에 못 미치면 회선이 좁은 것이다: 지나간 양보다 낮게 바로 내린다
//! - 한동안 아무것도 오지 않다가 한꺼번에 오면 무선이 잠깐 멈췄던 것이다: 양을 줄여도 멈춤은 사라지지 않으므로
//!   그 프레임들은 빼고 보고, 멈춰 있던 시간의 비율만큼만 낮춘다
//! - 줄을 서지 않고 비트레이트를 다 쓰고 있으면 올린다. 막힌 뒤에는 회선에 여유가 뚜렷할 때만 바로 올리고,
//!   그렇지 않으면 한동안 기다렸다가 올려 본다
//! - 내려도 프레임이 빨라지지 않으면 회선 탓이 아니다(받는 기기가 느림): 되돌리고 한동안 그대로 둔다
//! - 회선이 멀면(왕복 시간이 길면) 응답이 오는 동안 보낼 수 있는 만큼 더 보낸다

use std::time::{Duration, Instant};

/// 이보다 낮추지 않는다 (kbps)
const MIN_KBPS: f64 = 2000.0;
/// 좁은 회선은 이만큼만 채운다: 프레임의 크기가 들쭉날쭉해도 줄을 서지 않도록
const FILL: f64 = 0.75;
/// 한 번 판단하는 데 필요한 시간과 프레임 수
const WINDOW: (Duration, usize) = (Duration::from_millis(500), 8);
/// 프레임이 드문드문 지나가면 덜 모였어도 판단한다
const SLOW_WINDOW: (Duration, usize) = (Duration::from_millis(1000), 3);
/// 보낸 것이 있는데 이만큼 답이 없었으면 회선이 멈췄던 것일 수 있다 (초)
const STALL: f64 = 0.06;
/// 멈춤이 잦아 판단하지 못하는 일이 이만큼 이어지면 멈춘 시간까지 넣어서 본다
const UNCLEAR: u32 = 4;
/// 멈춰 있던 시간의 비율은 이만큼의 시간(초) 동안의 평균을 쓴다
const SHARE_TIME: f64 = 3.0;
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
        self.length = (self.length * 2).min(Duration::from_secs(60));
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
    sent: Instant,
    /// ACK 가 온 시각
    at: Instant,
    /// 보낸 뒤 ACK 까지 (초)
    rtt: f64,
    /// 그 가운데 앞 프레임의 ACK 가 온 뒤의 시간 (초)
    after: f64,
    /// 그 가운데 이 프레임이 회선을 차지한 시간 (초). 모아서 판단할 때 정한다
    busy: f64,
    bytes: f64,
}

/// 프레임이 지나간 모습: 한 장의 크기(바이트)와 1초에 지나갈 수 있는 장수
#[derive(Clone, Copy)]
struct Flow {
    size: f64,
    pace: f64,
}

impl Flow {
    fn of(s: &[Sample]) -> Flow {
        let n = s.len() as f64;
        let busy = s.iter().map(|s| s.busy).sum::<f64>().max(1e-6);
        Flow { size: s.iter().map(|s| s.bytes).sum::<f64>() / n, pace: n / busy }
    }

    /// 지나갈 수 있는 양 (바이트/초)
    fn through(&self) -> f64 {
        (self.size * self.pace).max(1.0)
    }
}

/// 회선이 멈춰 있던 시간 (초)
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Stalls {
    pub total: f64,
    pub longest: f64,
}

pub struct Bitrate {
    max: f64,
    now: f64,
    /// 최대 속도로 보낼 때의 프레임 간격 (초)
    interval: f64,
    /// 응답을 기다리지 않고 더 보내도 되는 프레임 수
    ahead: usize,
    /// 빈 회선에서 가장 빨리 돌아온 프레임
    base: Option<Sample>,
    last_ack: Option<Instant>,
    changed_at: Option<Instant>,
    samples: Vec<Sample>,
    since: Instant,
    /// 멈춤이 잦아 잇달아 판단하지 못한 횟수
    unclear: u32,
    /// 회선이 멈춰 있던 시간의 비율 (0~1)
    share: f64,
    stalls: Stalls,
    /// 마지막으로 내리기 전의 비트레이트와 모습, 내린 시각
    before: Option<(f64, Flow, Instant)>,
    /// 마지막으로 막혔을 때 지나간 양 (kbps)
    ceiling: f64,
    /// 막힌 뒤 올리지 않고 기다리는 중
    no_rise: Wait,
    /// 회선 탓이 아니어서 내리지 않는 중
    no_cut: Wait,
    /// 여유가 뚜렷해 보여서 기다리지 않고 올린 시각. 그러다 바로 막히면 한동안 그렇게 올리지 않는다
    leapt: Option<Instant>,
    no_leap: Wait,
}

/// 가운데 값 (짝수 개면 작은 쪽)
pub fn median(values: impl Iterator<Item = f64>) -> f64 {
    let mut v: Vec<f64> = values.collect();
    v.sort_by(f64::total_cmp);
    v.get(v.len().saturating_sub(1) / 2).copied().unwrap_or(0.0)
}

/// 회선이 잠깐 멈춘 때에 걸린 프레임을 뺀 나머지와, 멈춰 있던 시간
fn without_stalls(s: &[Sample]) -> (Vec<Sample>, Stalls) {
    // 대부분의 프레임이 지나가는 데 걸린 시간 (한 장에, 1바이트에)
    let frame = median(s.iter().map(|s| s.busy));
    let byte = median(s.iter().map(|s| s.busy / s.bytes.max(1.0)));
    // 그보다 훨씬 오래 답이 없었던 프레임
    let stopped: Vec<&Sample> = s.iter().filter(|s| s.busy > STALL.max(4.0 * frame.max(byte * s.bytes))).collect();
    let stalls = Stalls {
        total: stopped.iter().map(|s| s.busy).sum(),
        longest: stopped.iter().map(|s| s.busy).fold(0.0, f64::max),
    };
    // 멈춤이 끝날 때 보내져 있던 프레임은 모두 늦게 왔다
    let clean = s.iter().filter(|s| !stopped.iter().any(|x| s.sent < x.at && s.at >= x.at)).copied().collect();
    (clean, stalls)
}

impl Bitrate {
    pub fn new(max_kbps: u32, fps: u32) -> Bitrate {
        Bitrate {
            max: max_kbps as f64,
            now: max_kbps as f64,
            interval: 1.0 / fps.max(1) as f64,
            ahead: 0,
            base: None,
            last_ack: None,
            changed_at: None,
            samples: Vec::new(),
            since: Instant::now(),
            unclear: 0,
            share: 0.0,
            stalls: Stalls::default(),
            before: None,
            ceiling: 0.0,
            no_rise: Wait::new(Duration::from_secs(5)),
            no_cut: Wait::new(Duration::from_secs(10)),
            leapt: None,
            no_leap: Wait::new(Duration::from_secs(10)),
        }
    }

    /// 지금 쓸 비트레이트
    pub fn kbps(&self) -> u32 {
        self.now as u32
    }

    /// 회선이 멀어서 응답을 기다리지 않고 더 보내도 되는 프레임 수
    pub fn ahead(&self) -> usize {
        self.ahead
    }

    /// 지난번에 물은 뒤로 회선이 멈춰 있던 시간
    pub fn take_stalls(&mut self) -> Stalls {
        std::mem::take(&mut self.stalls)
    }

    /// `sent` 에 보낸 프레임의 ACK 가 `now` 에 왔다
    pub fn acked(&mut self, sent: Instant, bytes: usize, now: Instant) {
        let secs = |from: Instant| now.saturating_duration_since(from).as_secs_f64();
        // 앞 프레임이 다 지나간 시각
        let free = self.last_ack.map_or(sent, |t| t.max(sent));
        let sample = Sample { sent, at: now, rtt: secs(sent), after: secs(free), busy: 0.0, bytes: bytes as f64 };
        let old = |b: &Sample| now.saturating_duration_since(b.at) > BASE_AGE;
        if free == sent && self.base.is_none_or(|b| sample.rtt <= b.rtt || old(&b)) {
            self.base = Some(sample);
        }
        if self.last_ack.is_some_and(|t| sent.saturating_duration_since(t) > PAUSE) {
            self.samples.clear();
        }
        self.last_ack = Some(now);
        if self.changed_at.is_some_and(|t| sent < t) {
            return; // 예전 비트레이트로 만든 프레임
        }
        if self.samples.is_empty() {
            self.since = free;
        }
        self.samples.push(sample);
        let time = now.saturating_duration_since(self.since);
        if [WINDOW, SLOW_WINDOW].iter().any(|w| time >= w.0 && self.samples.len() >= w.1) {
            let samples = std::mem::take(&mut self.samples);
            self.judge(samples, time.as_secs_f64(), now);
        }
    }

    /// 빈 회선의 왕복 시간(초)을 돌려주고, 프레임마다 회선을 차지한 시간을 채운다.
    ///
    /// 왕복 시간 = 거리 + 크기 / 속도. 거리와 속도는 서로 있어야 구할 수 있으므로,
    /// 거리가 없다고 보고 시작해 몇 번 되풀이하며 맞춰 간다
    fn measure(&self, s: &mut [Sample]) -> f64 {
        let mut far = 0.0;
        for _ in 0..8 {
            for s in s.iter_mut() {
                s.busy = s.after.min(s.rtt - far).max(0.0);
            }
            let through = Flow::of(s).through();
            far = self.base.map_or(0.0, |b| (b.rtt - b.bytes / through).max(0.0));
        }
        far
    }

    /// `time` 초 동안 모은 프레임을 보고 비트레이트와 더 보낼 수를 정한다
    fn judge(&mut self, mut all: Vec<Sample>, time: f64, now: Instant) {
        let far = self.measure(&mut all);
        let (clean, stalls) = without_stalls(&all);
        self.stalls.total += stalls.total;
        self.stalls.longest = self.stalls.longest.max(stalls.longest);
        self.share += ((stalls.total / time).min(1.0) - self.share) * (time / SHARE_TIME).min(1.0);

        let known = clean.len() >= SLOW_WINDOW.1 && clean.len() * 3 >= all.len();
        self.unclear = if known { 0 } else { self.unclear + 1 };
        if !known && self.unclear < UNCLEAR {
            return;
        }
        let whole = Flow::of(&all).through();
        let s = if known { clean } else { all };
        let flow = Flow::of(&s);
        // 한 장을 처리하는 시간은 거리가 아니다: 받는 기기가 느리면 더 보내도 쌓이기만 한다
        let one = median(s.iter().map(|s| s.busy));
        self.ahead = ((far - one).max(0.0) / self.interval) as usize;

        let least = MIN_KBPS.min(self.max);
        let before = self.before.take().filter(|(_, _, at)| now.saturating_duration_since(*at) < EFFECT);
        // 줄을 선 시간. 막히면 허용한 만큼 줄을 서고(보통 3장), 막히지 않으면 한 장 간격 안에 돌아온다. 그 가운데를 기준으로 한다
        let queue = median(s.iter().map(|s| s.rtt)) - far;
        if queue <= self.interval * 2.0 {
            if before.is_some() {
                self.no_cut.reset(); // 내린 것이 효과가 있었다
            }
            // 조금씩 계속 바뀌지 않도록 5% 단위로
            let top = (self.max * (1.0 - (self.share * 20.0).floor() / 20.0)).max(least);
            // 지금 비트레이트에서 한 장에 쓸 수 있는 크기
            let budget = self.now * 125.0 * self.interval;
            if self.now > top * 1.15 {
                self.set(top, now);
            } else if self.now < top && flow.size > budget * 0.6 {
                let room = flow.through() / 125.0 * FILL;
                if room > self.now * 1.5 && !self.no_leap.active(now) {
                    self.leapt = Some(now);
                    self.set((self.now * 1.5).min(top), now);
                } else if !self.no_rise.active(now) {
                    self.set((self.now * 1.15).min(top), now);
                }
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
        if self.no_cut.active(now) {
            return;
        }
        // 가끔 멈추기도 하는 회선이면 그만큼 덜 지나간다
        let through = whole.max(flow.through() * 0.7) / 125.0;
        // 무엇 때문인지 모르고 내릴 때는 조금씩
        let to = (through * FILL).max(if known { least } else { self.now * 0.7 }).max(least);
        if to < self.now * 0.97 {
            if (through / self.ceiling - 1.0).abs() > 0.25 {
                self.no_rise.reset(); // 지난번과 다른 높이에서 막혔다
            }
            self.ceiling = through;
            self.no_rise.start(now);
            if self.leapt.take().is_some_and(|t| now.saturating_duration_since(t) < EFFECT) {
                self.no_leap.start(now);
            }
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
        /// 무선이 멈추는 간격과 길이 (초)
        stop: (f64, f64),
    }

    impl Link {
        fn new(kbps: f64, rtt_ms: f64) -> Link {
            Link { kbps, rtt_ms, decode_ms: 2.0, stop: (1.0, 0.0) }
        }

        /// 멈춰 있으면 풀리는 시각
        fn open(&self, t: f64) -> f64 {
            let into = t % self.stop.0;
            if into < self.stop.1 {
                t - into + self.stop.1
            } else {
                t
            }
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
        /// 앞 프레임을 보낸 시각
        last: f64,
    }

    impl Sim {
        fn new() -> Sim {
            Sim {
                rate: Bitrate::new(MAX, 60),
                start: Instant::now(),
                min_size: 0.0,
                t: 0.0,
                line_free: 0.0,
                decoder_free: 0.0,
                inflight: VecDeque::new(),
                frames: 0,
                last: 0.0,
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

        /// 크기가 `bytes`(보낼 때까지 걸린 시간을 넣어 구함)인 프레임 하나
        fn frame(&mut self, bytes: impl Fn(f64) -> f64, link: Link, rtts: &mut Vec<f64>) {
            self.receive(self.t, rtts);
            let max = 3 + self.rate.ahead();
            if self.inflight.len() >= max {
                self.t = self.t.max(self.inflight[self.inflight.len() - max].1);
            }
            self.receive(self.t, rtts);
            let sent = self.t;
            let bytes = bytes(sent - self.last);
            self.last = sent;
            self.line_free = link.open(link.open(self.line_free.max(sent)) + bytes / (link.kbps * 125.0));
            self.decoder_free = self.decoder_free.max(self.line_free + link.rtt_ms / 2000.0) + link.decode_ms / 1000.0;
            let ack = link.open(self.decoder_free + link.rtt_ms / 2000.0);
            self.inflight.push_back((sent, ack, bytes as usize));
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
                    // 크기는 정한 값 둘레에서 들쭉날쭉하고, 오랜만에 보내는 프레임은 크다
                    let wobble = [1.0, 0.7, 1.3, 0.9, 1.1, 0.6, 1.4][self.frames as usize % 7];
                    let (kbps, least) = (self.rate.kbps() as f64, self.min_size);
                    let bytes = |gap: f64| (kbps * 125.0 * gap.clamp(1.0 / 60.0, 1.0 / 12.0) * wobble).max(least);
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
            self.frame(|_| 500.0, link, &mut Vec::new());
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
    fn far_lines_get_more_frames_at_once() {
        for rtt in [4.0, 40.0, 80.0, 150.0, 220.0] {
            // 작은 프레임이 먼저 지나간 때와, 처음부터 계속 움직인 때
            for rest in [true, false] {
                let link = Link::new(60_000.0, rtt);
                let mut s = Sim::new();
                if rest {
                    s.rest(0.0, link);
                }
                let r = s.run(20, link);
                assert!(r[3..].iter().all(|r| r.1 >= 58 && r.0 == MAX), "{rtt} ms: {r:?}");
                // 가까우면 늘 허용하는 3장으로 넉넉하고, 멀어도 필요한 것보다 많이 보내지는 않는다
                let need = rtt / 1000.0 * 60.0;
                assert!(s.rate.ahead() as f64 <= need + 1.0, "{rtt} ms: {}", s.rate.ahead());
            }
        }
    }

    #[test]
    fn slow_line_gets_smaller_frames_instead_of_a_queue() {
        for (kbps, rtt) in [(4_000.0, 10.0), (8_000.0, 10.0), (15_000.0, 10.0), (8_000.0, 120.0)] {
            let link = Link::new(kbps, rtt);
            let mut s = Sim::new();
            s.rest(0.0, link);
            let r = s.run(60, link);
            // 몇 초 안에 자리를 잡고, 그 뒤로는 거의 늘 60fps 에 줄을 서지 않는다
            let good = |r: &(u32, u32, f64)| {
                r.1 >= 56 && r.2 < rtt + 35.0 && (r.0 as f64) > kbps * 0.6 && (r.0 as f64) < kbps * 1.15
            };
            assert!(r[4..].iter().filter(|r| good(r)).count() >= 50, "{kbps} {rtt}: {r:?}");
        }
    }

    #[test]
    fn slow_from_the_start() {
        // 작은 프레임이 한 번도 없이 큰 키 프레임 뒤로 계속 움직인다
        for kbps in [3_000.0, 5_000.0, 8_000.0] {
            let link = Link::new(kbps, 10.0);
            let mut s = Sim::new();
            s.frame(|_| 250_000.0, link, &mut Vec::new());
            let r = s.run(12, link);
            assert!(r[4..].iter().all(|r| (r.0 as f64) < kbps * 1.2 && r.1 >= 48), "{kbps}: {r:?}");
        }
    }

    #[test]
    fn comes_back_when_the_line_does() {
        let (good, bad) = (Link::new(60_000.0, 8.0), Link::new(5_000.0, 8.0));
        let mut s = Sim::new();
        s.rest(0.0, good);
        let r = s.run_with(60, |t| if (10.0..20.0).contains(&t) { bad } else { good });
        assert!(r[..9].iter().all(|r| r.0 == MAX));
        assert!(r[12..19].iter().all(|r| r.0 < 6_000), "{r:?}");
        assert!(r[25..].iter().all(|r| r.0 == MAX && r.1 >= 59), "{r:?}");
    }

    #[test]
    fn short_stalls_do_not_blur_the_picture() {
        // 무선이 멈추는 간격과 길이, 그동안 지켜야 할 비트레이트
        for (every, stop, least) in [(3.0, 0.3, 0.8), (1.1, 0.12, 0.75), (1.0, 0.3, 0.5), (0.9, 0.4, 0.4)] {
            let link = Link { stop: (every, stop), ..Link::new(60_000.0, 6.0) };
            let mut s = Sim::new();
            s.rest(0.5, link);
            let r = s.run(60, link);
            let mean = r[5..].iter().map(|r| r.0 as f64).sum::<f64>() / r[5..].len() as f64;
            assert!(mean > MAX as f64 * least, "{every} {stop}: {mean} {r:?}");
            // 멈춰 있지 않은 동안에는 거의 다 보낸다
            let open = 60.0 * (1.0 - stop / every);
            let fps = r[5..].iter().map(|r| r.1 as f64).sum::<f64>() / r[5..].len() as f64;
            assert!(fps > open * 0.95, "{every} {stop}: {fps}");
            // 로그에 적을 멈춤
            let stalls = s.rate.take_stalls();
            let share = stalls.total / 60.0;
            assert!((share / (stop / every) - 1.0).abs() < 0.3, "{every} {stop}: {stalls:?}");
            assert!((stalls.longest - stop).abs() < 0.05, "{every} {stop}: {stalls:?}");
            assert_eq!(s.rate.take_stalls(), Stalls::default());
        }
    }

    #[test]
    fn a_line_that_stalls_can_also_be_slow() {
        let link = Link { stop: (1.1, 0.12), ..Link::new(8_000.0, 6.0) };
        let mut s = Sim::new();
        s.rest(0.5, link);
        let r = s.run(60, link);
        assert!(r[5..].iter().filter(|r| r.0 < 8_000 && r.0 > 3_500).count() > 48, "{r:?}");
        let fps = r[5..].iter().map(|r| r.1 as f64).sum::<f64>() / r[5..].len() as f64;
        assert!(fps > 48.0, "{fps} {r:?}");
    }

    #[test]
    fn a_slow_device_is_not_taken_for_a_slow_line() {
        // 한 장 처리하는 데 25ms 걸리는 기기: 화질을 낮춰도, 더 보내도 빨라지지 않는다
        let link = Link { decode_ms: 25.0, ..Link::new(100_000.0, 4.0) };
        let mut s = Sim::new();
        s.rest(0.0, Link::new(100_000.0, 4.0));
        let r = s.run(120, link);
        assert!(r.iter().filter(|r| r.0 == MAX).count() > 105, "{r:?}");
        assert_eq!(s.rate.ahead(), 0);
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
            s.frame(|_| 800.0, link, &mut Vec::new());
            s.t += 0.12;
        }
        assert_eq!(s.rate.kbps(), low);
    }

    #[test]
    fn small_changes_do_not_lower_it() {
        // 글자를 입력하는 동안 무선이 자꾸 멈춘다
        let link = Link { stop: (0.7, 0.3), ..Link::new(60_000.0, 6.0) };
        let mut s = Sim::new();
        for _ in 0..600 {
            s.frame(|_| 800.0, link, &mut Vec::new());
            s.t += 0.12;
        }
        assert!(s.rate.kbps() > MAX * 4 / 10, "{}", s.rate.kbps());
    }

    #[test]
    fn limits() {
        let link = Link::new(500.0, 10.0);
        let mut s = Sim::new();
        s.rest(0.0, link);
        assert_eq!(s.run(30, link).last().unwrap().0, MIN_KBPS as u32);
        // 상한이 그보다 낮으면 상한 그대로
        assert_eq!(Bitrate::new(800, 60).kbps(), 800);
    }
}
