//! 회선에 맞춰 비트레이트와, 응답을 기다리지 않고 보낼 프레임 수 정하기. 설정의 `bitrate_kbps` 는 상한이 된다.
//!
//! 보낸 프레임이 돌아오는(ACK) 모습과, 응답을 기다리느라 보내지 못한 시간만 보고 판단한다.
//! - 보낼 것이 있는데도 기다렸고 회선은 쉬지 않았으면 회선이 좁은 것이다: 지나간 양보다 낮게 바로 내린다
//! - 기다리는 동안 회선도 놀았거나 프레임이 줄을 서지 않았으면 회선이 먼 것이다: 화질은 그대로 두고,
//!   응답이 오는 동안 보낼 수 있는 만큼 더 보낸다
//! - 줄을 선 것인지 먼 것인지는, 앞에 보낸 것이 모두 돌아온 뒤에 혼자 보낸 프레임을 보면 안다.
//!   그런 프레임이 없어서 알 수 없으면 가끔 한 번 비우고 재어 본다
//! - 한동안 아무것도 오지 않다가 한꺼번에 오면 무선이 잠깐 멈췄던 것이다: 양을 줄여도 멈춤은 사라지지 않으므로
//!   그 프레임들은 빼고 보고, 멈춰 있던 시간의 비율만큼만 낮춘다
//! - 내려도 프레임이 빨라지지 않으면 회선 탓이 아니다(받는 기기가 느림): 되돌리고 한동안 그대로 둔다.
//!   되돌리자마자 더 느려지면 잘못 본 것이므로 다시 내린다
//! - 막히지 않고 비트레이트를 다 쓰고 있으면 올린다. 막힌 뒤에는 회선에 여유가 뚜렷할 때만 바로 올리고,
//!   그렇지 않으면 한동안 기다렸다가 올려 본다

use std::time::{Duration, Instant};

/// 이보다 낮추지 않는다 (kbps)
const MIN_KBPS: f64 = 2000.0;
/// 좁은 회선은 이만큼만 채운다: 프레임의 크기가 들쭉날쭉해도 줄을 서지 않도록
const FILL: f64 = 0.75;
/// 한 번 판단하는 데 필요한 시간과 프레임 수
const WINDOW: (Duration, usize) = (Duration::from_millis(500), 8);
/// 프레임이 드문드문 지나가면 덜 모였어도 판단한다
const SLOW_WINDOW: (Duration, usize) = (Duration::from_millis(1000), 3);
/// 이만큼 보낸 것이 없으면 쉬었다가 다시 시작한 것이다
const PAUSE: Duration = Duration::from_millis(200);

/// 회선의 거리에 꼭 맞는 수보다 이만큼 더 보낸다: 응답이 조금 늦어져도 쉬지 않도록
const SPARE: f64 = 2.0;
/// 회선이 아무리 멀어도 응답을 기다리지 않고 보내는 프레임은 이만큼까지
const MAX_AHEAD: usize = 16;

/// 응답을 기다린 시간이 이 비율을 넘고
const HELD: f64 = 0.05;
/// 지나간 프레임이 최대 속도의 이만큼에 못 미치면 막힌 것이다
const FULL: f64 = 0.93;
/// 다만 그동안 회선이 이 비율보다 오래 놀았으면 좁은 것이 아니라 먼 것이다
const IDLE: f64 = 0.3;

/// 보낸 것이 있는데 이만큼 답이 없었으면 회선이 멈췄던 것일 수 있다 (초)
const STALL: f64 = 0.06;
/// 멈춤이 잦아 판단하지 못하는 일이 이만큼 이어지면 멈춘 시간까지 넣어서 본다
const UNCLEAR: u32 = 4;
/// 멈춰 있던 시간의 비율은 이만큼의 시간(초) 동안의 평균을 쓴다
const SHARE_TIME: f64 = 3.0;

/// 프레임이 이만큼 작아졌는데도
const SMALLER: f64 = 1.6;
/// 이만큼 빨라지지 않았으면 받는 기기가 느린 것이다
const FASTER: f64 = 1.15;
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
        Wait { until: None, first, length: Duration::ZERO }
    }

    /// 기다린 뒤에 또 그러면 두 배로 기다린다. 기다리는 동안에 또 그런 것은 이어진 일이므로 늘리지 않는다
    fn start(&mut self, now: Instant) {
        if !self.active(now) || self.length.is_zero() {
            self.length = (self.length * 2).clamp(self.first, Duration::from_secs(60));
        }
        self.until = Some(now + self.length);
    }

    fn active(&self, now: Instant) -> bool {
        self.until.is_some_and(|t| now < t)
    }

    fn stop(&mut self) {
        self.until = None;
    }

    /// 다음 기다림은 처음부터 다시 짧게
    fn reset(&mut self) {
        self.length = Duration::ZERO;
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
    bytes: f64,
    /// 앞에 보낸 것이 모두 돌아온 뒤에 보냈다: 줄을 서지 않았다
    alone: bool,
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
        let time = s.iter().map(|s| s.after).sum::<f64>().max(1e-6);
        Flow { size: s.iter().map(|s| s.bytes).sum::<f64>() / n, pace: n / time }
    }

    /// 지나갈 수 있는 양 (바이트/초)
    fn through(&self) -> f64 {
        (self.size * self.pace).max(1.0)
    }
}

/// 한동안 지나간 프레임들을 간추린 것 (시간은 초, 크기는 바이트)
struct View {
    flow: Flow,
    /// 보통 프레임의 크기, 돌아오는 시간, 앞 프레임이 지나간 뒤로 걸리는 시간
    size: f64,
    rtt: f64,
    one: f64,
    /// 1바이트가 지나가는 시간
    byte: f64,
    /// 가장 큰 프레임의 크기
    largest: f64,
    /// 가장 빨리 돌아온 프레임, 그 가운데 줄을 서지 않은 것
    best: Sample,
    alone: Option<Sample>,
    /// 회선의 빠르기 (바이트/초): 적어도, 어림, 많아야
    speed: (f64, f64, f64),
    /// 처음부터 끝까지 비슷한 빠르기로 지나갔다
    steady: bool,
}

impl View {
    fn of(s: &[Sample]) -> View {
        let quicker = |a: &&Sample, b: &&Sample| a.rtt.total_cmp(&b.rtt);
        let (a, b) = s.split_at(s.len() / 2);
        View {
            flow: Flow::of(s),
            size: median(s.iter().map(|s| s.bytes)),
            rtt: median(s.iter().map(|s| s.rtt)),
            one: median(s.iter().map(|s| s.after)),
            byte: median(s.iter().map(|s| s.after / s.bytes.max(1.0))),
            largest: s.iter().map(|s| s.bytes).fold(0.0, f64::max),
            best: *s.iter().min_by(quicker).unwrap(),
            alone: s.iter().filter(|s| s.alone).min_by(quicker).copied(),
            speed: speed(s),
            steady: (0.6..1.6).contains(&(Flow::of(a).pace / Flow::of(b).pace)),
        }
    }
}

/// 회선의 빠르기 (바이트/초): 적어도, 어림, 많아야. 큰 프레임이 작은 프레임보다 얼마나 늦게 돌아오는지로 안다.
/// 거리나 받는 기기가 처리하는 시간은 크기와 상관없으므로 섞이지 않는다
fn speed(s: &[Sample]) -> (f64, f64, f64) {
    let n = s.len() as f64;
    let mean = |f: &dyn Fn(&Sample) -> f64| s.iter().map(f).sum::<f64>() / n;
    let own = own_time(s);
    let (bytes, time) = (mean(&|s| s.bytes), mean(&own));
    let xx = mean(&|s| (s.bytes - bytes).powi(2)).max(1.0);
    let xy = mean(&|s| (s.bytes - bytes) * (own(s) - time));
    let yy = mean(&|s| (own(s) - time).powi(2));
    // 1바이트에 걸리는 시간과 그 오차
    let byte = xy / xx;
    let error = ((yy - byte * xy).max(0.0) / xx / (n - 2.0).max(1.0)).sqrt();
    let speed = |byte: f64| 1.0 / byte.max(1e-9);
    (speed(byte + 2.0 * error), speed(byte), speed(byte - 2.0 * error))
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
    /// 회선이 놀지 않으려면 응답을 기다리지 않고 보내야 하는 프레임 수
    need: usize,
    /// 줄을 서지 않고 가장 빨리 돌아온 프레임: 회선의 거리
    far: Option<Sample>,
    /// 거리를 재려고, 보낸 것이 모두 돌아올 때까지 보내지 않는 중
    drain: bool,
    /// 거리를 다시 재지 않고 기다리는 중
    no_drain: Wait,
    /// 보낼 것이 있는데 응답을 기다리느라 보내지 못한 시간 (초)
    waited: f64,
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
    /// 여유가 뚜렷해 보여서 기다리지 않고 올린 시각. 그러다 바로 막히면 한동안 그렇게 올리지 않는다
    leapt: Option<Instant>,
    no_leap: Wait,
    /// 받는 기기가 느린 것으로 보고 되돌린 시각과, 그 전에 1초에 지나가던 장수
    device: Option<(Instant, f64)>,
    /// 받는 기기가 느려서 내리지 않는 중
    no_cut: Wait,
    /// 기기가 느린 것으로 잘못 보았으므로 한동안 그렇게 보지 않는다
    no_device: Wait,
}

/// 가운데 값 (짝수 개면 작은 쪽)
pub fn median(values: impl Iterator<Item = f64>) -> f64 {
    let mut v: Vec<f64> = values.collect();
    v.sort_by(f64::total_cmp);
    v.get(v.len().saturating_sub(1) / 2).copied().unwrap_or(0.0)
}

/// 앞 프레임을 기다린 시간과 회선의 거리를 뺀, 그 프레임 때문에 걸린 시간 (초)
fn own_time(s: &[Sample]) -> impl Fn(&Sample) -> f64 {
    let least = s.iter().map(|s| s.rtt).fold(f64::MAX, f64::min);
    move |s| s.after.min(s.rtt - least)
}

/// 회선이 잠깐 멈춘 때에 걸린 프레임을 뺀 나머지와, 멈춰 있던 시간
fn without_stalls(s: &[Sample]) -> (Vec<Sample>, Stalls) {
    let late = own_time(s);
    // 대부분의 프레임이 지나가는 데 걸린 시간 (한 장에, 1바이트에)
    let frame = median(s.iter().map(&late));
    let byte = median(s.iter().map(|s| late(s) / s.bytes.max(1.0)));
    // 그보다 훨씬 오래 답이 없었던 프레임
    let stopped: Vec<&Sample> = s.iter().filter(|s| late(s) > STALL.max(4.0 * frame.max(byte * s.bytes))).collect();
    let stalls = Stalls {
        total: stopped.iter().map(|s| late(s)).sum(),
        longest: stopped.iter().map(|s| late(s)).fold(0.0, f64::max),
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
            need: 0,
            far: None,
            drain: false,
            no_drain: Wait::new(Duration::from_secs(5)),
            waited: 0.0,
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
            leapt: None,
            no_leap: Wait::new(Duration::from_secs(10)),
            device: None,
            no_cut: Wait::new(Duration::from_secs(10)),
            no_device: Wait::new(Duration::from_secs(10)),
        }
    }

    /// 지금 쓸 비트레이트
    pub fn kbps(&self) -> u32 {
        self.now as u32
    }

    /// 응답을 기다리지 않고 보낼 프레임 수: 설정한 수, 회선이 멀면 그 거리에 맞는 수.
    /// 거리를 재려고 비우는 동안에는 1 (모두 돌아온 뒤에 한 장)
    pub fn window(&self, setting: usize) -> usize {
        if self.drain {
            return 1;
        }
        setting.max(self.need.min(MAX_AHEAD))
    }

    /// 보낸 것이 모두 돌아왔고, 이제 다음 프레임을 보낸다
    pub fn drained(&mut self) {
        self.drain = false;
    }

    /// 보낼 것이 있는데 응답을 기다리느라 보내지 못했다
    pub fn waited(&mut self, time: Duration) {
        self.waited += time.as_secs_f64();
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
        let sample =
            Sample { sent, at: now, rtt: secs(sent), after: secs(free), bytes: bytes as f64, alone: free == sent };
        if self.last_ack.is_some_and(|t| sent.saturating_duration_since(t) > PAUSE) {
            self.samples.clear();
        }
        self.last_ack = Some(now);
        if self.changed_at.is_some_and(|t| sent < t) {
            return; // 예전 비트레이트로 만든 프레임
        }
        if self.samples.is_empty() {
            self.since = free;
            self.waited = 0.0;
        }
        self.samples.push(sample);
        let time = now.saturating_duration_since(self.since);
        if [WINDOW, SLOW_WINDOW].iter().any(|w| time >= w.0 && self.samples.len() >= w.1) {
            let samples = std::mem::take(&mut self.samples);
            self.judge(samples, time.as_secs_f64(), now);
        }
    }

    /// `time` 초 동안 모은 프레임을 보고 비트레이트와 보낼 수를 정한다
    fn judge(&mut self, all: Vec<Sample>, time: f64, now: Instant) {
        let waited = std::mem::take(&mut self.waited);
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
        let v = View::of(if known { &clean } else { &all });
        // 멈춘 것 말고도 응답을 기다렸는지, 그동안 회선도 놀았는지
        let held = waited - stalls.total > time * HELD;
        let idle = held && 1.0 - v.byte * v.flow.through() > IDLE;

        // 보통 크기의 프레임이 줄을 서지 않고 돌아오는 시간
        let near = self.distance(&v, idle);
        // 이 비트레이트에서 한 장에 걸려도 되는 시간보다 늦지 않았으면 줄을 서지 않은 것이다
        let quick = v.rtt - near <= self.interval.max(v.size / (self.now * 125.0));
        // 줄을 섰으면 한 장이 지나가는 시간보다 자주 보내 봐야 더 쌓이기만 한다
        let each = if quick { self.interval } else { v.one.max(self.interval) };
        let need = (near / each + SPARE) as usize;

        self.need = need.min(self.need * 2 + 6);
        self.before = self.before.filter(|b| now.saturating_duration_since(b.2) < EFFECT);
        if held && !idle && !quick && v.flow.pace < FULL / self.interval {
            // 가끔 멈추기도 하는 회선이면 그만큼 덜 지나간다
            let through = whole.max(v.flow.through() * 0.7) / 125.0;
            // 무엇 때문인지 모르고 내릴 때는 조금씩
            let least = if known { 0.0 } else { self.now * 0.7 };
            if self.blocked(&v, through, least, now) && v.rtt - near > near {
                self.drain = true; // 줄이 거리보다 길면, 비우면서 거리를 다시 재어도 손해가 없다
            }
        } else {
            // 줄을 선 것인지 멀어진 것인지 모르겠으면 비우고 재어 본다
            if v.best.rtt - near > self.interval * 1.5 && !self.no_drain.active(now) {
                self.no_drain.start(now);
                self.drain = true;
            }
            self.flowing(&v, now);
        }
    }

    /// 보통 크기의 프레임이 줄을 서지 않고 돌아오는 시간 (초)
    fn distance(&mut self, v: &View, idle: bool) -> f64 {
        let far = match (v.alone, self.far) {
            (Some(alone), _) => alone,
            // 회선이 놀았으면 줄을 선 것이 아니므로, 늦어진 만큼 멀어진 것이다
            (None, Some(far)) if far.rtt < v.best.rtt && !idle => far,
            _ => v.best,
        };
        self.far = Some(far);
        // 큰 프레임으로 잰 것이면 큰 만큼을 뺀다
        (far.rtt - (far.bytes - v.size).max(0.0) * v.byte).max(0.0)
    }

    /// 막히지 않았다: 여유가 있으면 올린다
    fn flowing(&mut self, v: &View, now: Instant) {
        let least = MIN_KBPS.min(self.max);
        // 조금씩 계속 바뀌지 않도록 5% 단위로
        let top = (self.max * (1.0 - (self.share * 20.0).floor() / 20.0)).max(least);
        // 지금 비트레이트에서 한 장에 쓸 수 있는 크기
        let budget = self.now * 125.0 * self.interval;
        let (_, speed, most) = v.speed;
        // 막혔을 때보다 뚜렷이 많이 지나가면 그때의 회선이 아니므로 더 기다리지 않는다
        if v.flow.through() / 125.0 > self.ceiling * 1.25 {
            self.no_rise.stop();
            self.no_leap.stop();
        }
        if v.largest > budget && most / 125.0 * FILL < self.now * 0.7 {
            // 막히기 전에 미리 내린다 (멈춘 화면의 큰 키 프레임이 오래 걸렸을 때)
            self.set((speed / 125.0 * FILL).max(least), now);
        } else if self.now > top * 1.15 {
            self.set(top, now);
        } else if self.now < top && v.flow.size > budget * 0.6 {
            // 회선은 적어도 이만큼 빠르다
            let room = v.speed.0.max(v.best.bytes / v.best.rtt) / 125.0 * FILL;
            if room > self.now * 1.5 && !self.no_leap.active(now) {
                self.leapt = Some(now);
                self.set((self.now * 1.5).min(top), now);
            } else if !self.no_rise.active(now) && most / 125.0 * FILL > self.now * 1.15 {
                self.set((self.now * 1.15).min(top), now);
            }
        }
    }

    /// 보내고 싶은 만큼 보내지 못했고 회선은 쉬지 않았다: 회선이 좁으면 `through` (kbps) 에 맞춰 내리고,
    /// 받는 기기가 느리면 그대로 둔다. 이번에는 `least` 보다 낮추지 않는다. 반환: 내렸는지
    fn blocked(&mut self, v: &View, through: f64, least: f64, now: Instant) -> bool {
        if let Some((kbps, old, _)) = self.before {
            let smaller = old.size / v.flow.size;
            if v.flow.pace >= old.pace * smaller.sqrt().min(FASTER) {
                self.before = None; // 프레임이 작아진 만큼 빨라졌다
                self.no_cut.reset();
            } else if smaller > SMALLER && !self.no_device.active(now) {
                // 작아져도 빨라지지 않았다: 받는 기기가 느린 것이므로 되돌린다
                self.before = None;
                self.device = Some((now, v.flow.pace));
                self.no_cut.start(now);
                self.set(kbps, now);
                return false;
            }
        }
        if self.no_cut.active(now) {
            let (at, pace) = self.device.unwrap_or((now, 0.0));
            if v.flow.pace > pace * 0.7 {
                return false;
            }
            self.no_cut.stop();
            if now.saturating_duration_since(at) < EFFECT {
                self.no_device.start(now); // 되돌리자마자 더 느려졌다: 회선이 좁은 것이다
            }
        }
        let to = (through * FILL).max(least).max(MIN_KBPS.min(self.max));
        if to >= self.now * 0.97 {
            return false;
        }
        if (through / self.ceiling - 1.0).abs() > 0.5 {
            self.no_rise.reset(); // 지난번과 다른 높이에서 막혔다
        }
        self.ceiling = through;
        self.no_rise.start(now);
        if self.leapt.take().is_some_and(|t| now.saturating_duration_since(t) < EFFECT) {
            self.no_leap.start(now);
        }
        // 보는 동안에 회선이 달라졌으면 내린 뒤와 견줄 수 없다
        if self.before.is_none() && v.steady {
            self.before = Some((self.now, v.flow, now));
        }
        self.set(to, now);
        true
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
    /// 설정의 `max_inflight`
    const SETTING: usize = 3;
    const FRAME: f64 = 1.0 / 60.0;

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
            Link { kbps, rtt_ms, decode_ms: 12.0, stop: (1.0, 0.0) }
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

    /// 인코더가 한 장의 크기를 정하는 방식
    #[derive(Clone, Copy, Debug)]
    enum Encoder {
        /// 드문드문 보내도 한 장의 크기는 그대로 (윈도우)
        SameSize,
        /// 1초의 양을 맞추므로 드문드문 보내면 한 장이 커진다 (맥)
        SameSpeed,
    }

    const ENCODERS: [Encoder; 2] = [Encoder::SameSize, Encoder::SameSpeed];

    /// 1초 동안: 비트레이트, 보낸 프레임 수, 평균 왕복 ms
    type Second = (u32, u32, f64);

    struct Sim {
        rate: Bitrate,
        encoder: Encoder,
        start: Instant,
        /// 화면이 바뀌는 간격 (초)
        every: f64,
        /// 가장 낮은 화질에서도 한 장이 이보다 작아지지 않는다 (바이트)
        min_size: f64,
        t: f64,
        /// 다음 프레임을 보낼 수 있는 시각
        next: f64,
        line_free: f64,
        decoder_free: f64,
        inflight: VecDeque<(f64, f64, usize)>, // 보낸 시각, ACK 시각, 크기
        frames: u32,
        /// 앞 프레임을 보낸 시각
        last: f64,
        /// 거리를 재려고 비운 횟수
        drains: u32,
    }

    impl Sim {
        fn new(encoder: Encoder) -> Sim {
            Sim {
                rate: Bitrate::new(MAX, 60),
                encoder,
                start: Instant::now(),
                every: FRAME,
                min_size: 0.0,
                t: 0.0,
                next: 0.0,
                line_free: 0.0,
                decoder_free: 0.0,
                inflight: VecDeque::new(),
                frames: 0,
                last: 0.0,
                drains: 0,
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
            // 기다리는 동안에도 보내도 되는 수가 달라진다
            while self.inflight.len() >= self.rate.window(SETTING) {
                let ack = self.inflight[self.inflight.len() - self.rate.window(SETTING)].1;
                self.rate.waited(Duration::from_secs_f64((ack - self.t).max(0.0)));
                self.t = self.t.max(ack);
                self.receive(self.t, rtts);
            }
            self.drains += (self.rate.window(SETTING) == 1) as u32;
            if self.inflight.is_empty() {
                self.rate.drained();
            }
            let sent = self.t;
            let bytes = bytes(sent - self.last);
            self.last = sent;
            self.next = self.next.max(sent - FRAME) + FRAME;
            self.line_free = link.open(link.open(self.line_free.max(sent)) + bytes / (link.kbps * 125.0));
            self.decoder_free = self.decoder_free.max(self.line_free + link.rtt_ms / 2000.0) + link.decode_ms / 1000.0;
            let ack = link.open(self.decoder_free + link.rtt_ms / 2000.0);
            self.inflight.push_back((sent, ack, bytes as usize));
            self.frames += 1;
        }

        fn run(&mut self, secs: u32, link: Link) -> Vec<Second> {
            self.run_with(secs, |_| link)
        }

        /// 계속 움직이는 화면을 보낸다
        fn run_with(&mut self, secs: u32, link: impl Fn(f64) -> Link) -> Vec<Second> {
            let mut out = Vec::new();
            for _ in 0..secs {
                let (end, first) = (self.t.floor() + 1.0, self.frames);
                let mut rtts = Vec::new();
                while self.t < end {
                    // 크기는 정한 값 둘레에서 들쭉날쭉하다
                    let wobble = [1.0, 0.7, 1.3, 0.9, 1.1, 0.6, 1.4][self.frames as usize % 7];
                    let (kbps, least, encoder) = (self.rate.kbps() as f64, self.min_size, self.encoder);
                    let bytes = |gap: f64| {
                        let gap = match encoder {
                            Encoder::SameSize => FRAME,
                            Encoder::SameSpeed => gap.clamp(FRAME, 5.0 * FRAME),
                        };
                        (kbps * 125.0 * gap * wobble).max(least)
                    };
                    self.frame(bytes, link(self.t), &mut rtts);
                    self.t = self.next.max(self.t + self.every - FRAME);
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

    fn mean(values: impl Iterator<Item = f64>) -> f64 {
        let v: Vec<f64> = values.collect();
        v.iter().sum::<f64>() / v.len() as f64
    }

    #[test]
    fn stays_at_the_top_on_a_good_line() {
        for encoder in ENCODERS {
            for link in [Link::new(100_000.0, 4.0), Link::new(40_000.0, 15.0), Link::new(100_000.0, 150.0)] {
                let mut s = Sim::new(encoder);
                s.rest(0.0, link);
                assert!(s.run(30, link).iter().all(|r| r.0 == MAX), "{encoder:?} {} {}", link.kbps, link.rtt_ms);
            }
        }
    }

    #[test]
    fn far_lines_get_more_frames_at_once() {
        for encoder in ENCODERS {
            for rtt in [4.0, 40.0, 80.0, 150.0, 200.0] {
                // 작은 프레임이 먼저 지나간 때와, 처음부터 계속 움직인 때
                for rest in [true, false] {
                    let link = Link::new(60_000.0, rtt);
                    let mut s = Sim::new(encoder);
                    if rest {
                        s.rest(0.0, link);
                    }
                    let r = s.run(20, link);
                    assert!(r[3..].iter().all(|r| r.1 >= 58 && r.0 == MAX), "{encoder:?} {rtt} {rest}: {r:?}");
                    // 필요한 것보다 많이 보내지는 않는다
                    let need = (rtt + link.decode_ms + 10.0) / 1000.0 / FRAME;
                    let window = s.rate.window(SETTING);
                    assert!((window as f64) < need.max(1.0) + 3.0, "{encoder:?} {rtt} {rest}: {window}");
                }
            }
        }
    }

    #[test]
    fn slow_line_gets_smaller_frames_instead_of_a_queue() {
        let near = [(4_000.0, 10.0), (8_000.0, 10.0), (15_000.0, 10.0)];
        let far = [(15_000.0, 40.0), (8_000.0, 120.0), (8_000.0, 150.0)];
        for encoder in ENCODERS {
            for (kbps, rtt) in near.into_iter().chain(far) {
                for rest in [true, false] {
                    let link = Link::new(kbps, rtt);
                    let mut s = Sim::new(encoder);
                    if rest {
                        s.rest(0.0, link);
                    }
                    let r = s.run(60, link);
                    // 몇 초 안에 자리를 잡고, 그 뒤로는 (가끔 올려 보는 때 말고는) 60fps 에 줄을 서지 않는다
                    let good = |r: &&Second| {
                        r.1 >= 56 && r.2 < rtt + 50.0 && (r.0 as f64) > kbps * 0.5 && (r.0 as f64) < kbps * 1.15
                    };
                    let count = r[5..].iter().filter(good).count();
                    assert!(count >= 44, "{encoder:?} {kbps} {rtt} {rest}: {count} {r:?}");
                }
            }
        }
    }

    #[test]
    fn slow_from_the_start() {
        // 작은 프레임이 한 번도 없이 큰 키 프레임 뒤로 계속 움직인다
        for encoder in ENCODERS {
            for kbps in [3_000.0, 5_000.0, 8_000.0] {
                let link = Link::new(kbps, 10.0);
                let mut s = Sim::new(encoder);
                s.frame(|_| 250_000.0, link, &mut Vec::new());
                let r = s.run(14, link);
                let good = r[4..].iter().filter(|r| (r.0 as f64) < kbps && r.1 >= 56 && r.2 < 60.0).count();
                assert!(good >= 8, "{encoder:?} {kbps}: {good} {r:?}");
            }
        }
    }

    #[test]
    fn the_first_picture_shows_a_slow_line() {
        for encoder in ENCODERS {
            for (kbps, slow) in [(3_000.0, true), (100_000.0, false)] {
                let link = Link::new(kbps, 10.0);
                let mut s = Sim::new(encoder);
                s.frame(|_| 200_000.0, link, &mut Vec::new());
                for _ in 0..12 {
                    s.t += 0.15;
                    s.frame(|_| 1_000.0, link, &mut Vec::new());
                }
                // 움직이기 전에 이미 내렸으므로 처음부터 밀리지 않는다
                assert_eq!(s.rate.kbps() < 3_000, slow, "{encoder:?} {kbps}: {}", s.rate.kbps());
                let r = s.run(5, link);
                assert!(r.iter().skip(1).all(|r| r.1 >= 40 && r.2 < 80.0), "{encoder:?} {kbps}: {r:?}");
            }
        }
    }

    #[test]
    fn comes_back_when_the_line_does() {
        let (good, bad) = (Link::new(60_000.0, 8.0), Link::new(5_000.0, 8.0));
        for encoder in ENCODERS {
            let mut s = Sim::new(encoder);
            s.rest(0.0, good);
            let r = s.run_with(60, |t| if (10.0..20.0).contains(&t) { bad } else { good });
            assert!(r[..9].iter().all(|r| r.0 == MAX), "{encoder:?} {r:?}");
            assert!(r[13..19].iter().all(|r| r.0 < 6_000), "{encoder:?} {r:?}");
            assert!(r[30..].iter().all(|r| r.0 == MAX && r.1 >= 59), "{encoder:?} {r:?}");
        }
        // 그동안 화면을 다 보내지 못했으면, 얼마나 오래 좁았든 몇 번을 올려 보다가 막혔든 바로 돌아온다
        for narrow in 5..30 {
            let mut s = Sim::new(Encoder::SameSize);
            s.min_size = 10_000.0;
            let end = 5 + narrow;
            let r = s.run_with(end + 5, |t| {
                let uneven = ((t * 7919.0).sin() * 43758.5).fract().abs() * 8.0;
                let kbps = if (5.0..end as f64).contains(&t) { 3_500.0 } else { 60_000.0 };
                Link { decode_ms: 4.0 + uneven, ..Link::new(kbps, 8.0) }
            });
            assert!(r[end as usize + 4].0 > 10_000, "{narrow} {r:?}");
        }
    }

    #[test]
    fn a_line_that_narrows_step_by_step_is_not_taken_for_a_slow_device() {
        for encoder in ENCODERS {
            let mut s = Sim::new(encoder);
            let r = s.run_with(40, |t| {
                Link::new(if t < 8.0 { 60_000.0 } else if t < 10.0 { 10_000.0 } else { 4_000.0 }, 10.0)
            });
            let good = r[13..].iter().filter(|r| r.0 < 4_600 && r.1 >= 55).count();
            assert!(good >= 25, "{encoder:?}: {good} {r:?}");
        }
    }

    #[test]
    fn follows_the_distance() {
        // 중계를 거치다가 직접 연결되거나, 그 반대
        let (near, far) = (Link::new(60_000.0, 6.0), Link::new(60_000.0, 120.0));
        for encoder in ENCODERS {
            let mut s = Sim::new(encoder);
            let r = s.run_with(30, |t| if (6.0..18.0).contains(&t) { far } else { near });
            assert!(r[9..18].iter().all(|r| r.1 >= 58 && r.0 == MAX), "{encoder:?} {r:?}");
            assert!(r[20..].iter().all(|r| r.1 >= 59 && r.2 < 45.0 && r.0 == MAX), "{encoder:?} {r:?}");
            assert!(s.rate.window(SETTING) <= 5, "{encoder:?} {}", s.rate.window(SETTING));
        }
    }

    #[test]
    fn measures_the_distance_only_when_it_is_unclear() {
        for encoder in ENCODERS {
            // 1초에 20번 바뀌는 화면. 멀어진 뒤에는 혼자 지나가는 프레임이 없지만 기다리지도 않는다
            let mut s = Sim::new(encoder);
            s.every = 0.05;
            s.run(5, Link::new(60_000.0, 6.0));
            assert_eq!(s.drains, 0);
            let far = Link::new(60_000.0, 100.0);
            s.run(20, far);
            assert_eq!(s.drains, 1, "{encoder:?}");
            assert!(s.rate.window(SETTING) > SETTING);
            // 그래서 갑자기 많이 움직여도 바로 다 보낸다
            s.every = FRAME;
            let r = s.run(5, far);
            assert!(r[1..].iter().all(|r| r.1 >= 58), "{encoder:?} {r:?}");
        }
    }

    #[test]
    fn short_stalls_do_not_blur_the_picture() {
        // 무선이 멈추는 간격과 길이, 그동안 지켜야 할 비트레이트
        for (every, stop, least) in [(3.0, 0.3, 0.8), (1.1, 0.12, 0.75), (1.0, 0.3, 0.5), (0.9, 0.4, 0.4)] {
            for encoder in ENCODERS {
                let link = Link { stop: (every, stop), ..Link::new(60_000.0, 6.0) };
                let mut s = Sim::new(encoder);
                s.rest(0.5, link);
                let r = s.run(60, link);
                let kbps = mean(r[5..].iter().map(|r| r.0 as f64));
                assert!(kbps > MAX as f64 * least, "{encoder:?} {every} {stop}: {kbps} {r:?}");
                // 멈춰 있지 않은 동안에는 거의 다 보낸다
                let fps = mean(r[5..].iter().map(|r| r.1 as f64));
                assert!(fps > 60.0 * (1.0 - stop / every) * 0.95, "{encoder:?} {every} {stop}: {fps}");
                // 로그에 적을 멈춤
                let stalls = s.rate.take_stalls();
                let share = stalls.total / 60.0;
                assert!((share / (stop / every) - 1.0).abs() < 0.3, "{encoder:?} {every} {stop}: {stalls:?}");
                assert!((stalls.longest - stop).abs() < 0.05, "{encoder:?} {every} {stop}: {stalls:?}");
                assert_eq!(s.rate.take_stalls(), Stalls::default());
            }
        }
    }

    #[test]
    fn a_line_that_stalls_can_also_be_slow() {
        let link = Link { stop: (1.1, 0.12), ..Link::new(8_000.0, 6.0) };
        for encoder in ENCODERS {
            let mut s = Sim::new(encoder);
            s.rest(0.5, link);
            let r = s.run(60, link);
            assert!(r[5..].iter().filter(|r| r.0 < 8_000 && r.0 > 3_000).count() > 48, "{encoder:?} {r:?}");
            let fps = mean(r[5..].iter().map(|r| r.1 as f64));
            assert!(fps > 48.0, "{encoder:?} {fps} {r:?}");
        }
    }

    #[test]
    fn a_slow_device_is_not_taken_for_a_slow_line() {
        // 한 장 처리하는 데 25ms 걸리는 기기: 화질을 낮춰도, 더 보내도 빨라지지 않는다
        for encoder in ENCODERS {
            for (rtt, window) in [(4.0, SETTING), (120.0, 9)] {
                let link = Link { decode_ms: 25.0, ..Link::new(100_000.0, rtt) };
                let mut s = Sim::new(encoder);
                s.rest(0.0, link);
                let r = s.run(120, link);
                let good = r[3..].iter().filter(|r| r.0 == MAX && r.1 >= 39 && r.2 < rtt + 110.0).count();
                assert!(good > 100, "{encoder:?} {rtt}: {good} {r:?}");
                assert!(s.rate.window(SETTING) <= window, "{encoder:?} {rtt}: {}", s.rate.window(SETTING));
            }
        }
    }

    #[test]
    fn frames_that_cannot_shrink_do_not_drag_it_down() {
        let link = Link::new(8_000.0, 10.0);
        for encoder in ENCODERS {
            let mut s = Sim::new(encoder);
            s.min_size = 60_000.0;
            s.rest(0.0, link);
            let r = s.run(30, link);
            assert!(r.iter().all(|r| r.0 > 4_000), "{encoder:?} {r:?}");
        }
    }

    #[test]
    fn small_changes_do_not_raise_it() {
        let link = Link::new(4_000.0, 10.0);
        for encoder in ENCODERS {
            let mut s = Sim::new(encoder);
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
    }

    #[test]
    fn small_changes_do_not_lower_it() {
        // 글자를 입력하는 동안 무선이 자꾸 멈춘다
        let link = Link { stop: (0.7, 0.3), ..Link::new(60_000.0, 6.0) };
        let mut s = Sim::new(Encoder::SameSize);
        for _ in 0..600 {
            s.frame(|_| 800.0, link, &mut Vec::new());
            s.t += 0.12;
        }
        assert!(s.rate.kbps() > MAX * 4 / 10, "{}", s.rate.kbps());
        // 응답이 들쭉날쭉하다: 크기와 상관없는 흔들림을 느린 회선으로 보지 않는다
        let mut s = Sim::new(Encoder::SameSize);
        let mut random = 1u32;
        for _ in 0..5000 {
            random = random.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            let (size, late) = ((random >> 16) % 6_000, (random >> 24) % 30);
            let link = Link { decode_ms: 5.0 + late as f64, ..Link::new(60_000.0, 6.0) };
            s.frame(|_| 300.0 + size as f64, link, &mut Vec::new());
            s.t += 0.12;
            assert_eq!(s.rate.kbps(), MAX);
        }
    }

    #[test]
    fn limits() {
        let link = Link::new(500.0, 10.0);
        let mut s = Sim::new(Encoder::SameSize);
        s.rest(0.0, link);
        assert_eq!(s.run(30, link).last().unwrap().0, MIN_KBPS as u32);
        // 상한이 그보다 낮으면 상한 그대로
        assert_eq!(Bitrate::new(800, 60).kbps(), 800);
        // 설정한 수보다 적게 보내지 않고, 아무리 멀어도 끝없이 늘리지 않는다
        assert_eq!(Bitrate::new(MAX, 60).window(5), 5);
        let link = Link::new(60_000.0, 900.0);
        let mut s = Sim::new(Encoder::SameSize);
        s.run(20, link);
        assert_eq!(s.rate.window(SETTING), MAX_AHEAD);
    }
}
