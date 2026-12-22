//! 영상 전송 상태를 가끔 로그에 한 줄로 적는다: 느릴 때 무엇 때문인지(화면, 인코더, 회선) 로그만 보고 알 수 있도록.

use std::time::{Duration, Instant};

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
    now: Counts,
}

#[derive(Default)]
struct Counts {
    /// 화면이 계속 움직인 시간과 그동안 보낸 양
    moving: Duration,
    frames: u32,
    bytes: u64,
    keys: u32,
    /// 앞서 보낸 프레임의 응답을 기다린 시간
    held: Duration,
    encode: Vec<Duration>,
}

impl Report {
    pub fn new(now: Instant) -> Report {
        Report { start: now, since: now, last: None, idle: Duration::ZERO, now: Counts::default() }
    }

    /// 화면이 바뀌기를 기다렸다
    pub fn idle(&mut self, time: Duration) {
        self.idle += time;
    }

    /// 보낼 것이 있는데 앞 프레임의 응답을 기다렸다
    pub fn held(&mut self, time: Duration) {
        self.now.held += time;
    }

    pub fn sent(&mut self, now: Instant, bytes: usize, key: bool, encode: Duration) {
        let c = &mut self.now;
        if let Some(last) = self.last.filter(|_| self.idle < STILL) {
            c.moving += now.saturating_duration_since(last);
            c.frames += 1;
            c.bytes += bytes as u64;
        }
        c.keys += key as u32;
        c.encode.push(encode);
        self.last = Some(now);
        self.idle = Duration::ZERO;
    }

    /// 적을 때가 되었으면 한 줄. 처음 1분은 10초마다, 그 뒤로는 1분마다이며 화면이 움직이지 않았으면 미룬다
    pub fn line(&mut self, now: Instant, kbps: u32, rtt_ms: f64) -> Option<String> {
        let first_minute = now.saturating_duration_since(self.start) < Duration::from_secs(61);
        let every = Duration::from_secs(if first_minute { 10 } else { 60 });
        if now.saturating_duration_since(self.since) < every || self.now.frames < MIN_FRAMES {
            return None;
        }
        self.since = now;
        let mut c = std::mem::take(&mut self.now);
        c.encode.sort();
        let secs = c.moving.as_secs_f64().max(0.001);
        let ms = |d: Duration| d.as_secs_f64() * 1000.0;
        Some(format!(
            "영상: {:.0}fps (움직인 {:.0}초), {:.1}Mbps, 키 프레임 {}, 인코딩 {:.0}ms (최대 {:.0}ms), 응답 {rtt_ms:.0}ms, 비트레이트 {:.1}Mbps, 회선 대기 {:.0}%",
            c.frames as f64 / secs,
            secs,
            c.bytes as f64 * 8.0 / 1e6 / secs,
            c.keys,
            ms(c.encode[c.encode.len() / 2]),
            ms(*c.encode.last().unwrap()),
            kbps as f64 / 1000.0,
            (c.held.as_secs_f64() / secs * 100.0).min(100.0),
        ))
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
        // 움직이는 화면 2초 (50fps, 한 장마다 응답을 2ms 기다림)
        for i in 0..=100u32 {
            r.idle(MS * 10);
            r.held(MS * 2);
            r.sent(t + MS * 20 * i, 25_000, i == 0, MS * (5 + i % 3));
        }
        // 그 뒤로는 글자만 입력 (0.5초마다 한 장)
        for i in 1..=10u32 {
            r.idle(MS * 490);
            r.sent(t + MS * (2000 + 500 * i), 1000, false, MS * 3);
        }
        assert_eq!(r.line(t + MS * 9000, 20_000, 12.3), None);
        assert_eq!(
            r.line(t + MS * 10_000, 20_000, 12.3).unwrap(),
            "영상: 50fps (움직인 2초), 10.0Mbps, 키 프레임 1, 인코딩 6ms (최대 7ms), 응답 12ms, 비트레이트 20.0Mbps, 회선 대기 10%"
        );
        // 새로 센다
        assert_eq!(r.line(t + MS * 20_001, 20_000, 12.3), None);
    }

    #[test]
    fn slow_frames_count_as_moving() {
        // 화면은 계속 바뀌는데 회선이 막혀 1초에 5장밖에 못 보냄
        let t = Instant::now();
        let mut r = Report::new(t);
        for i in 0..=50u32 {
            r.held(MS * 180);
            r.sent(t + MS * 200 * i, 300_000, true, MS * 20);
        }
        let line = r.line(t + MS * 10_000, 20_000, 500.0).unwrap();
        assert!(line.starts_with("영상: 5fps (움직인 10초), 12.0Mbps, 키 프레임 51,"), "{line}");
        assert!(line.ends_with("회선 대기 92%"), "{line}");
    }

    #[test]
    fn often_at_first_then_once_a_minute() {
        let t = Instant::now();
        let mut r = Report::new(t);
        let mut lines = Vec::new();
        for i in 0..60 * 200u32 {
            let now = t + Duration::from_secs_f64(i as f64 / 60.0);
            r.sent(now, 1000, false, MS);
            if r.line(now, 1, 1.0).is_some() {
                lines.push(i / 60);
            }
        }
        assert_eq!(lines, [10, 20, 30, 40, 50, 60, 120, 180]);
    }
}
