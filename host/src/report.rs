//! 영상 전송 상태를 가끔 로그에 한 줄로 적는다: 느릴 때 무엇 때문인지(화면, 인코더, 회선) 로그만 보고 알 수 있도록.

use std::time::{Duration, Instant};

use crate::rate::{median, Stalls};

/// 프레임 사이에 화면이 바뀌기를 이보다 오래 기다렸으면 움직이는 화면이 아니다
const STILL: Duration = Duration::from_millis(50);
/// 이만큼은 움직여야 적는다
const MIN_FRAMES: u32 = 20;

pub struct Report {
    start: Instant,
    since: Instant,
    last: Option<Instant>,
    /// 마지막 프레임 뒤로 화면이 바뀌기를 기다린 시간
    idle: Duration,
    /// 마지막 프레임 뒤로 화면이 바뀐 횟수
    changed: u32,
    now: Counts,
}

#[derive(Default)]
struct Counts {
    /// 화면이 계속 움직인 시간과 그동안 바뀐 횟수, 보낸 양
    moving: Duration,
    changed: u32,
    frames: u32,
    bytes: u64,
    keys: u32,
    /// 앞서 보낸 프레임의 응답을 기다린 시간
    held: Duration,
    encode: Vec<Duration>,
    /// 쓴 비트레이트의 처음과 끝 (가장 낮은 값, 가장 높은 값)
    kbps: Option<(u32, u32)>,
}

impl Report {
    pub fn new(now: Instant) -> Report {
        Report { start: now, since: now, last: None, idle: Duration::ZERO, changed: 0, now: Counts::default() }
    }

    /// 화면이 바뀌기를 기다렸다
    pub fn idle(&mut self, time: Duration) {
        self.idle += time;
    }

    /// 보낼 것이 있는데 앞 프레임의 응답을 기다렸다
    pub fn held(&mut self, time: Duration) {
        self.now.held += time;
    }

    /// 화면이 `times` 번 바뀌었다
    pub fn changed(&mut self, times: u32) {
        self.changed += times;
    }

    pub fn sent(&mut self, now: Instant, bytes: usize, key: bool, encode: Duration, kbps: u32) {
        let c = &mut self.now;
        if let Some(last) = self.last.filter(|_| self.idle < STILL) {
            c.moving += now.saturating_duration_since(last);
            c.changed += self.changed;
            c.frames += 1;
            c.bytes += bytes as u64;
        }
        c.keys += key as u32;
        c.encode.push(encode);
        c.kbps = Some(c.kbps.map_or((kbps, kbps), |(low, high)| (low.min(kbps), high.max(kbps))));
        self.last = Some(now);
        self.idle = Duration::ZERO;
        self.changed = 0;
    }

    /// 한 줄 적을 때가 되었는지. 처음 1분은 10초마다, 그 뒤로는 1분마다이며 화면이 움직이지 않았으면 미룬다
    pub fn due(&self, now: Instant) -> bool {
        let first_minute = now.saturating_duration_since(self.start) < Duration::from_secs(61);
        let every = Duration::from_secs(if first_minute { 10 } else { 60 });
        now.saturating_duration_since(self.since) >= every && self.now.frames >= MIN_FRAMES
    }

    /// 지난번에 적은 뒤의 상태. `answers` = 그동안 온 응답이 걸린 시간들(ms), `stalls` = 회선이 멈춰 있던 시간
    pub fn line(&mut self, now: Instant, mut answers: Vec<f64>, stalls: Stalls) -> String {
        self.since = now;
        let mut c = std::mem::take(&mut self.now);
        c.encode.sort();
        answers.sort_by(f64::total_cmp);
        let secs = c.moving.as_secs_f64().max(0.001);
        let ms = |d: Option<&Duration>| d.map_or(0.0, |d| d.as_secs_f64() * 1000.0);
        let share = |time: f64| (time / secs * 100.0).min(100.0);
        let (low, high) = c.kbps.map_or((0.0, 0.0), |(low, high)| (low as f64 / 1000.0, high as f64 / 1000.0));
        format!(
            "영상: {:.0}fps (화면 변화 {:.0}번/초, 움직인 {:.0}초), {:.1}Mbps, 키 프레임 {}, 인코딩 {:.0}ms (열에 하나는 {:.0}ms 넘음, 최대 {:.0}ms), \
             응답 {:.0}ms (열에 하나는 {:.0}ms 넘음), 비트레이트 {}Mbps, 응답 기다림 {:.0}%, 회선 멈춤 {:.0}%{}",
            c.frames as f64 / secs,
            c.changed as f64 / secs,
            secs,
            c.bytes as f64 * 8.0 / 1e6 / secs,
            c.keys,
            ms(c.encode.get(c.encode.len() / 2)),
            ms(c.encode.get(c.encode.len() * 9 / 10)),
            ms(c.encode.last()),
            median(answers.iter().copied()),
            answers.get(answers.len() * 9 / 10).copied().unwrap_or(0.0),
            if high - low < 0.05 { format!("{high:.1}") } else { format!("{low:.1}~{high:.1}") },
            share(c.held.as_secs_f64()),
            share(stalls.total),
            if stalls.longest > 0.0 { format!(" (최대 {:.0}ms)", stalls.longest * 1000.0) } else { String::new() },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: Duration = Duration::from_millis(1);

    #[test]
    fn counts_only_the_moving_time() {
        let t = Instant::now();
        let mut r = Report::new(t);
        // 움직이는 화면 2초 (50fps, 한 장마다 응답을 2ms 기다리고 그동안 화면은 한두 번 바뀜)
        for i in 0..=100u32 {
            r.idle(MS * 10);
            r.held(MS * 2);
            r.changed(1 + i % 2);
            r.sent(t + MS * 20 * i, 25_000, i == 0, MS * (5 + i % 3), if i < 50 { 20_000 } else { 12_500 });
        }
        // 그 뒤로는 글자만 입력 (0.5초마다 한 장)
        for i in 1..=10u32 {
            r.idle(MS * 490);
            r.changed(1);
            r.sent(t + MS * (2000 + 500 * i), 1000, false, MS * 3, 12_500);
        }
        assert!(!r.due(t + MS * 9000));
        assert!(r.due(t + MS * 10_000));
        let answers = (0..20).map(|i| if i % 9 == 0 { 140.0 } else { 12.3 }).collect();
        assert_eq!(
            r.line(t + MS * 10_000, answers, Stalls { total: 0.3, longest: 0.2 }),
            "영상: 50fps (화면 변화 75번/초, 움직인 2초), 10.0Mbps, 키 프레임 1, 인코딩 6ms (열에 하나는 7ms 넘음, 최대 7ms), \
             응답 12ms (열에 하나는 140ms 넘음), 비트레이트 12.5~20.0Mbps, 응답 기다림 10%, 회선 멈춤 15% (최대 200ms)"
        );
        // 새로 센다
        assert!(!r.due(t + MS * 20_001));
    }

    #[test]
    fn slow_frames_count_as_moving() {
        // 화면은 계속 바뀌는데 회선이 막혀 1초에 5장밖에 못 보냄
        let t = Instant::now();
        let mut r = Report::new(t);
        for i in 0..=50u32 {
            r.held(MS * 180);
            r.changed(12);
            r.sent(t + MS * 200 * i, 300_000, true, MS * 20, 20_000);
        }
        assert!(r.due(t + MS * 10_000));
        let line = r.line(t + MS * 10_000, Vec::new(), Stalls::default());
        assert!(line.starts_with("영상: 5fps (화면 변화 60번/초, 움직인 10초), 12.0Mbps, 키 프레임 51,"), "{line}");
        assert!(line.ends_with("비트레이트 20.0Mbps, 응답 기다림 92%, 회선 멈춤 0%"), "{line}");
    }

    #[test]
    fn often_at_first_then_once_a_minute() {
        let t = Instant::now();
        let mut r = Report::new(t);
        let mut lines = Vec::new();
        for i in 0..60 * 200u32 {
            let now = t + Duration::from_secs_f64(i as f64 / 60.0);
            r.sent(now, 1000, false, MS, 1);
            if r.due(now) {
                r.line(now, Vec::new(), Stalls::default());
                lines.push(i / 60);
            }
        }
        assert_eq!(lines, [10, 20, 30, 40, 50, 60, 120, 180]);
    }
}
