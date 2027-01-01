//! 모니터 없이 쓰기. 모니터가 꺼져 있거나 연결되어 있지 않으면 시스템이 화면을 그리지 않아서 보낼 그림이 없다.
//! 윈도우는 그래도 그리게 할 수 있다(platform 의 `draw_alone`). 그렇게 안 되면 연결해 있는 동안만 가상 모니터를 꽂는다.
//!
//! - 모니터는 잠에서 깨거나 입력을 바꿀 때 2~3초씩 사라지기도 하므로, 그보다 오래 없을 때만 꽂는다
//! - 진짜 모니터가 돌아오면 뺀다
//! - 연결이 끝나면 뺀다. 잠깐 끊겼다 다시 붙을 때를 위해 5초를 기다리며, 공유를 끄면 바로 뺀다

use std::time::{Duration, Instant};

use crate::resolution::MIN_DESKTOP;

/// 모니터가 이만큼 없으면 가상 모니터를 꽂는다
const MISSING: Duration = Duration::from_secs(4);
/// 모니터가 돌아오고 이만큼 지나면 가상 모니터를 뺀다
const BACK: Duration = Duration::from_secs(3);
/// 연결이 끝난 뒤 빼기까지
const GRACE: Duration = Duration::from_secs(5);
/// 꽂지 못했을 때 다시 해 볼 때까지
const RETRY: Duration = Duration::from_secs(60);
/// 처음부터 모니터 없이 켠 컴퓨터는 보통 이 너비까지만 그린다. 그럴 때는 가상 모니터가 낫다
const SMALL: u32 = 1024;

/// 모니터가 있는지 알아보고 가상 모니터를 꽂는 방법 (운영체제별 구현은 platform 의 `virtual_monitor`)
pub trait Monitors {
    /// 진짜 모니터가 있는지. 알 수 없으면 None
    fn real(&self) -> Option<bool>;
    /// 가상 모니터를 꽂을 준비가 되어 있는지
    fn ready(&self) -> bool;
    /// 가상 모니터를 꽂고 화면이 나올 때까지 기다린다. `exact` = 전에 쓰던 해상도가 있어도 `size` 로.
    /// 반환: `display` 에서 이 모니터를 가리키는 이름
    fn plug_in(&mut self, size: (u32, u32), exact: bool) -> Result<String, String>;
    fn unplug(&mut self);
}

/// 지금 할 일
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Due {
    Nothing,
    PlugIn,
    Unplug,
    /// 모니터가 없는데 가상 모니터도 꽂을 수 없다
    Stuck,
}

/// 가상 모니터를 꽂고 빼는 일을 맡는다
#[derive(Default)]
pub struct Headless<M> {
    monitors: M,
    /// 꽂아 둔 가상 모니터의 이름
    plugged: Option<String>,
    /// 진짜 모니터가 없어진 시각 (가상 모니터를 꽂아 둔 동안에는 돌아온 시각)
    since: Option<Instant>,
    /// 연결이 끝난 시각
    idle_since: Option<Instant>,
    /// 꽂지 못한 시각
    failed_at: Option<Instant>,
}

impl<M: Monitors> Headless<M> {
    pub fn plugged(&self) -> Option<&str> {
        self.plugged.as_deref()
    }

    pub fn ready(&self) -> bool {
        self.monitors.ready()
    }

    /// 꽂거나 뺄 때가 되었는지 (연결해 있는 동안 1초마다 부른다). `drawn` = 모니터가 없는데도 오고 있는 화면의 크기
    pub fn due(&mut self, now: Instant, drawn: Option<(u32, u32)>) -> Due {
        self.idle_since = None;
        let plugged = self.plugged.is_some();
        let past = |t: Instant, wait: Duration| now.saturating_duration_since(t) >= wait;
        match self.monitors.real() {
            // 진짜 모니터만 있거나, 진짜 모니터가 없어서 가상 모니터를 꽂아 두었다
            Some(real) if real != plugged => {
                self.since = None;
                self.failed_at = None;
                Due::Nothing
            }
            Some(_) if !past(*self.since.get_or_insert(now), if plugged { BACK } else { MISSING }) => Due::Nothing,
            Some(_) if plugged => Due::Unplug,
            Some(_) if drawn.is_some_and(|(w, h)| w.max(h) > SMALL) => Due::Nothing,
            Some(_) if self.monitors.ready() && self.failed_at.is_none_or(|t| past(t, RETRY)) => Due::PlugIn,
            Some(_) if drawn.is_some() => Due::Nothing,
            Some(_) => Due::Stuck,
            None => Due::Nothing,
        }
    }

    /// 화면 크기가 `screen` 인 기기에 맞는 가상 모니터를 꽂는다. 반환: 그 해상도
    pub fn plug_in(&mut self, screen: (u16, u16), exact: bool) -> Result<(u32, u32), String> {
        let size = size_for(screen);
        self.since = None;
        match self.monitors.plug_in(size, exact) {
            Ok(name) => {
                self.plugged = Some(name);
                self.failed_at = None;
                Ok(size)
            }
            Err(e) => {
                self.failed_at = Some(Instant::now());
                Err(e)
            }
        }
    }

    pub fn unplug(&mut self) {
        self.monitors.unplug();
        self.plugged = None;
        self.since = None;
        self.idle_since = None;
    }

    /// 연결이 끝난 뒤 시간이 지났으면 뺀다. `active` = 연결 중, `off` = 공유를 끔(바로 뺀다). 반환: 뺐는지
    pub fn tick(&mut self, now: Instant, active: bool, off: bool) -> bool {
        if self.plugged.is_none() || (active && !off) {
            self.idle_since = None;
            return false;
        }
        let since = *self.idle_since.get_or_insert(now);
        if !off && now.saturating_duration_since(since) < GRACE {
            return false;
        }
        self.unplug();
        true
    }
}

/// 기기의 화면에 꽉 차는 해상도. 글자가 너무 작아지지 않고 보내기도 가볍도록 1920x1200 까지만
fn size_for(screen: (u16, u16)) -> (u32, u32) {
    let (w, h) = (screen.0 as f64, screen.1 as f64);
    let ratio = (1920.0 / w).min(1200.0 / h).min(1.0);
    let side = |len: f64| (len * ratio / 2.0).round() as u32 * 2;
    let (w, h) = (side(w), side(h));
    // 화면 크기를 알려 주지 않는 기기이거나, 쓰기 불편할 만큼 좁아진다
    if w < MIN_DESKTOP.0 || h < MIN_DESKTOP.1 {
        return (1920, 1080);
    }
    (w, h)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Fake {
        real: Option<bool>,
        ready: bool,
        broken: bool,
        /// 꽂아 둔 가상 모니터의 해상도
        size: Option<(u32, u32)>,
    }

    impl Monitors for Fake {
        fn real(&self) -> Option<bool> {
            self.real
        }
        fn ready(&self) -> bool {
            self.ready
        }
        fn plug_in(&mut self, size: (u32, u32), _exact: bool) -> Result<String, String> {
            if self.broken {
                return Err("오류".into());
            }
            self.size = Some(size);
            Ok("V".into())
        }
        fn unplug(&mut self) {
            self.size = None;
        }
    }

    fn headless(real: bool, ready: bool) -> Headless<Fake> {
        Headless { monitors: Fake { real: Some(real), ready, ..Default::default() }, ..Default::default() }
    }

    fn clock() -> impl Fn(u64) -> Instant {
        let start = Instant::now();
        move |ms| start + Duration::from_millis(ms)
    }

    #[test]
    fn plugs_in_only_when_the_monitor_stays_away() {
        let at = clock();
        let mut h = headless(true, true);
        assert_eq!(h.due(at(0), None), Due::Nothing);
        // 2초 사라졌다 돌아온다
        h.monitors.real = Some(false);
        assert_eq!((h.due(at(1000), None), h.due(at(3000), None)), (Due::Nothing, Due::Nothing));
        h.monitors.real = Some(true);
        assert_eq!(h.due(at(3500), None), Due::Nothing);
        // 다시 사라지면 처음부터 센다. 잠깐 알 수 없어도 이어서 센다
        h.monitors.real = Some(false);
        assert_eq!((h.due(at(4000), None), h.due(at(7900), None)), (Due::Nothing, Due::Nothing));
        h.monitors.real = None;
        assert_eq!(h.due(at(8000), None), Due::Nothing);
        h.monitors.real = Some(false);
        assert_eq!(h.due(at(8100), None), Due::PlugIn);
        assert_eq!(h.plug_in((1680, 1050), true), Ok((1680, 1050)));
        assert_eq!((h.plugged(), h.monitors.size), (Some("V"), Some((1680, 1050))));
        assert_eq!((h.due(at(9000), None), h.due(at(99_000), None)), (Due::Nothing, Due::Nothing));
    }

    #[test]
    fn needs_no_virtual_monitor_when_pictures_come_anyway() {
        let at = clock();
        let drawn = Some((2560, 1440));
        let mut h = headless(false, true);
        assert_eq!((h.due(at(0), None), h.due(at(9000), drawn)), (Due::Nothing, Due::Nothing));
        // 화면이 끊기면 꽂는다
        assert_eq!(h.due(at(10_000), None), Due::PlugIn);
        // 처음부터 모니터 없이 켠 컴퓨터의 작은 화면: 꽂을 수 있으면 꽂고, 아니면 그대로 쓴다
        let small = Some((1024, 768));
        assert_eq!(h.due(at(11_000), small), Due::PlugIn);
        h.monitors.ready = false;
        assert_eq!(h.due(at(12_000), small), Due::Nothing);
        assert_eq!(h.due(at(13_000), None), Due::Stuck);
    }

    #[test]
    fn unplugs_when_the_monitor_is_back() {
        let at = clock();
        let mut h = headless(false, true);
        h.plug_in((0, 0), true).unwrap();
        h.monitors.real = Some(true);
        assert_eq!((h.due(at(0), None), h.due(at(2900), None)), (Due::Nothing, Due::Nothing));
        assert_eq!(h.due(at(3000), None), Due::Unplug);
        h.unplug();
        assert_eq!((h.plugged(), h.monitors.size), (None, None));
        assert_eq!(h.due(at(4000), None), Due::Nothing);
    }

    #[test]
    fn says_so_when_it_cannot_plug_in() {
        let at = clock();
        // 드라이버가 없음
        let mut h = headless(false, false);
        assert_eq!((h.due(at(0), None), h.due(at(4000), None)), (Due::Nothing, Due::Stuck));
        // 꽂다가 실패하면 1분 뒤에 다시 해 본다
        let mut h = headless(false, true);
        h.monitors.broken = true;
        assert_eq!((h.due(at(0), None), h.due(at(4000), None)), (Due::Nothing, Due::PlugIn));
        assert!(h.plug_in((0, 0), true).is_err());
        h.failed_at = Some(at(4000));
        assert_eq!((h.due(at(5000), None), h.due(at(9000), None), h.due(at(63_000), None)), (Due::Nothing, Due::Stuck, Due::Stuck));
        assert_eq!(h.due(at(64_000), None), Due::PlugIn);
        // 모니터가 돌아왔다가 또 없어지면 1분을 기다리지 않는다
        h.monitors.real = Some(true);
        assert_eq!(h.due(at(65_000), None), Due::Nothing);
        h.monitors.real = Some(false);
        assert_eq!((h.due(at(66_000), None), h.due(at(70_000), None)), (Due::Nothing, Due::PlugIn));
    }

    #[test]
    fn unplugs_after_the_connection_ends() {
        let at = clock();
        let mut h = headless(false, true);
        assert!(!h.tick(at(0), false, true));
        h.plug_in((0, 0), true).unwrap();
        assert!(!h.tick(at(0), true, false));
        // 3초 만에 다시 연결되면 그대로 둔다
        assert!(!h.tick(at(1000), false, false));
        assert!(!h.tick(at(4000), true, false));
        assert!(!h.tick(at(5000), false, false));
        assert!(!h.tick(at(9900), false, false));
        assert!(h.tick(at(10_000), false, false));
        assert_eq!(h.monitors.size, None);
        assert!(!h.tick(at(11_000), false, false));
        // 공유를 끄면 바로
        h.plug_in((0, 0), true).unwrap();
        assert!(h.tick(at(12_000), true, true));
    }

    #[test]
    fn size_fits_the_device() {
        let sizes = [
            ((1680, 1050), (1680, 1050)),
            ((1366, 768), (1366, 768)),
            ((1920, 1200), (1920, 1200)),
            ((2560, 1440), (1920, 1080)),
            ((3840, 2160), (1920, 1080)),
            ((2880, 1800), (1920, 1200)),
            ((3024, 1964), (1848, 1200)),
            ((3440, 1440), (1920, 804)),
            // 알 수 없음, 너무 작음, 세로로 긴 화면
            ((0, 0), (1920, 1080)),
            ((800, 600), (1920, 1080)),
            ((1080, 1920), (1920, 1080)),
        ];
        for (screen, size) in sizes {
            assert_eq!(size_for(screen), size, "{screen:?}");
        }
    }
}
