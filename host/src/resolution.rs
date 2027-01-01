//! 최적 해상도 자동 선택: 접속한 기기의 화면보다 이 컴퓨터의 화면이 크면,
//! 연결해 있는 동안만 모니터를 그 기기에 맞는 해상도로 바꾼다.
//!
//! - 해상도를 낮추기만 한다. 알맞은 해상도를 모니터가 지원하지 않으면 그대로 둔다
//! - 연결이 끝나면 되돌린다. 잠깐 끊겼다 다시 붙을 때 화면이 두 번 바뀌지 않도록 5초를 기다리며, 공유를 끄면 바로 되돌린다
//! - 그 사이 사용자가 해상도를 직접 바꿨으면 건드리지 않는다
//! - 원래 해상도를 상태 폴더의 `resolution-changed` 파일에도 적어 두어, 호스트가 갑자기 꺼져도 다시 켜질 때 되돌린다

use std::cmp::Reverse;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use miles_common::log;

/// 연결이 끝난 뒤 되돌리기까지 (되돌리지 못했을 때 다시 해 볼 때까지도)
const GRACE: Duration = Duration::from_secs(5);
/// 기기 화면에 꽉 찰 때의 확대 배율이 이보다 크면 알맞은 해상도로 보지 않는다
const MAX_ZOOM: f64 = 1.02;
/// 바탕 화면이 이보다 좁아지면 쓰기 불편하다 (긴 쪽, 짧은 쪽)
pub const MIN_DESKTOP: (u32, u32) = (1024, 640);

/// 모니터의 화면 모드
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Mode {
    /// 화면을 이루는 픽셀 수 (전송하는 그림의 크기)
    pub width: u32,
    pub height: u32,
    /// 바탕 화면의 크기 (macOS 는 포인트, Windows 는 픽셀 수와 같음)
    pub desk_w: u32,
    pub desk_h: u32,
    pub hz: u32,
    /// macOS 의 모드 번호 (Windows 는 0)
    pub id: i32,
}

impl Mode {
    fn same_size(&self, o: &Mode) -> bool {
        (self.width, self.height, self.desk_w, self.desk_h) == (o.width, o.height, o.desk_w, o.desk_h)
    }

    fn encode(&self) -> String {
        format!("{} {} {} {} {} {}", self.width, self.height, self.desk_w, self.desk_h, self.hz, self.id as u32)
    }

    fn decode(s: &str) -> Option<Mode> {
        let v: Vec<u32> = s.split(' ').map_while(|n| n.parse().ok()).collect();
        let [width, height, desk_w, desk_h, hz, id] = v[..] else { return None };
        Some(Mode { width, height, desk_w, desk_h, hz, id: id as i32 })
    }
}

/// 모니터의 해상도를 읽고 바꾸는 방법 (운영체제별 구현은 platform 의 `display`)
pub trait Display {
    fn current(&self, monitor: &str) -> Option<Mode>;
    /// 지금 방향(가로/세로)으로 쓸 수 있는 모드
    fn modes(&self, monitor: &str) -> Vec<Mode>;
    fn set(&self, monitor: &str, mode: &Mode) -> Result<(), String>;
}

/// `screen` 크기의 기기에서 보기에 알맞은 모드. 없으면(바꿀 필요가 없거나 지원하지 않으면) None.
///
/// `as_is` = 그 크기의 그림을 줄이지 않고 그대로 보내는지
pub fn choose(base: &Mode, screen: (u16, u16), modes: &[Mode], as_is: impl Fn(u32, u32) -> bool) -> Option<Mode> {
    let (cw, ch) = (screen.0 as u32, screen.1 as u32);
    if cw == 0 || ch == 0 || (base.width <= cw && base.height <= ch) {
        return None;
    }
    let zoom = |m: &Mode| (cw as f64 / m.width as f64).min(ch as f64 / m.height as f64);
    modes
        .iter()
        .filter(|m| m.width > 0 && m.height > 0 && m.width <= base.width && m.height <= base.height)
        .filter(|m| (1.0..=MAX_ZOOM).contains(&zoom(m)))
        .filter(|m| m.desk_w.max(m.desk_h) >= MIN_DESKTOP.0 && m.desk_w.min(m.desk_h) >= MIN_DESKTOP.1)
        .filter(|m| as_is(m.width, m.height))
        .max_by_key(|m| (m.width * m.height, m.desk_w * m.desk_h, Reverse(m.hz.abs_diff(base.hz))))
        .copied()
}

/// 바꿔 둔 모니터
#[derive(Clone, Debug, PartialEq)]
struct Changed {
    monitor: String,
    original: Mode,
    applied: Mode,
}

/// 모니터 해상도를 바꾸고 되돌리는 일을 맡는다. 바꾸거나 되돌리면 '최근 활동'에 적을 글을 돌려준다.
#[derive(Default)]
pub struct Resolution<D> {
    display: D,
    changed: Vec<Changed>,
    /// 연결이 끝난 시각
    idle_since: Option<Instant>,
    /// 되돌리지 못한 시각 (잠시 뒤 다시 해 본다)
    failed_at: Option<Instant>,
    file: Option<PathBuf>,
}

impl<D: Display> Resolution<D> {
    /// 바꿔 둔 해상도를 적을 파일을 정한다. 지난번에 되돌리지 못한 것이 적혀 있으면 이어받는다
    pub fn set_file(&mut self, file: PathBuf) {
        for line in std::fs::read_to_string(&file).unwrap_or_default().lines() {
            let mut it = line.split('\t');
            let (Some(monitor), Some(original), Some(applied)) = (it.next(), it.next(), it.next()) else { continue };
            if let (Some(original), Some(applied)) = (Mode::decode(original), Mode::decode(applied)) {
                self.changed.push(Changed { monitor: monitor.into(), original, applied });
            }
        }
        self.file = Some(file);
    }

    fn save(&self) {
        let Some(file) = &self.file else { return };
        if self.changed.is_empty() {
            let _ = std::fs::remove_file(file);
            return;
        }
        let line = |c: &Changed| format!("{}\t{}\t{}\n", c.monitor, c.original.encode(), c.applied.encode());
        let _ = std::fs::write(file, self.changed.iter().map(line).collect::<String>());
    }

    /// `monitor` 를 `screen` 크기의 기기에 맞춘다. (0, 0) 이면 원래 해상도로. 바꿔 둔 다른 모니터는 되돌린다
    pub fn fit(&mut self, monitor: &str, screen: (u16, u16), as_is: impl Fn(u32, u32) -> bool) -> Vec<String> {
        self.idle_since = None;
        if self.changed.is_empty() && screen == (0, 0) {
            return Vec::new();
        }
        let mut notes = self.restore(|c| c.monitor != monitor);
        let Some(now) = self.display.current(monitor) else { return notes };
        // 그 사이 사용자가 직접 바꿨으면 지금 해상도가 새 기준이다
        if self.changed.iter().any(|c| c.monitor == monitor && !c.applied.same_size(&now)) {
            self.changed.clear();
            self.save();
        }
        let original = self.changed.iter().find(|c| c.monitor == monitor).map_or(now, |c| c.original);
        let modes = if screen == (0, 0) { Vec::new() } else { self.display.modes(monitor) };
        let Some(target) = choose(&original, screen, &modes, as_is) else {
            notes.extend(self.restore(|c| c.monitor == monitor));
            return notes;
        };
        if target.same_size(&now) {
            return notes;
        }
        // 바꾸기 전에 적어 둔다: 바꾼 직후에 꺼져도 되돌릴 수 있도록
        let before = self.changed.clone();
        self.changed.retain(|c| c.monitor != monitor);
        self.changed.push(Changed { monitor: monitor.into(), original, applied: target });
        self.save();
        match self.display.set(monitor, &target) {
            Ok(()) => notes.push(format!(
                "접속한 기기에 맞게 해상도를 바꿨습니다: {}x{} → {}x{}",
                now.width, now.height, target.width, target.height
            )),
            Err(e) => {
                log!("해상도를 {}x{} 로 바꾸지 못했습니다: {e}", target.width, target.height);
                self.changed = before;
                self.save();
            }
        }
        notes
    }

    /// 연결이 끝난 뒤 시간이 지났으면 되돌린다. `active` = 연결 중, `off` = 공유를 끔(바로 되돌린다)
    pub fn tick(&mut self, now: Instant, active: bool, off: bool) -> Vec<String> {
        if self.changed.is_empty() || (active && !off) {
            self.idle_since = None;
            return Vec::new();
        }
        let since = *self.idle_since.get_or_insert(now);
        let early = |t: Instant| now.saturating_duration_since(t) < GRACE;
        if (!off && early(since)) || self.failed_at.is_some_and(early) {
            return Vec::new();
        }
        let notes = self.restore(|_| true);
        self.failed_at = (!self.changed.is_empty()).then_some(now);
        notes
    }

    fn restore(&mut self, which: impl Fn(&Changed) -> bool) -> Vec<String> {
        let mut notes = Vec::new();
        let before = self.changed.len();
        let display = &self.display;
        self.changed.retain(|c| {
            if !which(c) {
                return true;
            }
            // 모니터가 없어졌거나 사용자가 직접 바꿨으면 그대로 둔다
            if !display.current(&c.monitor).is_some_and(|now| now.same_size(&c.applied)) {
                return false;
            }
            let (w, h) = (c.original.width, c.original.height);
            match display.set(&c.monitor, &c.original) {
                Ok(()) => {
                    notes.push(format!("해상도를 원래대로 되돌렸습니다: {w}x{h}"));
                    false
                }
                Err(e) => {
                    log!("해상도를 {w}x{h} 로 되돌리지 못했습니다: {e}");
                    true
                }
            }
        });
        if self.changed.len() != before {
            self.save();
        }
        notes
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::collections::HashMap;

    fn mode(width: u32, height: u32, hz: u32) -> Mode {
        Mode { width, height, desk_w: width, desk_h: height, hz, id: 0 }
    }

    /// macOS 의 HiDPI 모드: 바탕 화면은 픽셀 수의 절반
    fn hidpi(width: u32, height: u32) -> Mode {
        Mode { width, height, desk_w: width / 2, desk_h: height / 2, hz: 60, id: 0 }
    }

    fn list(sizes: &[(u32, u32)]) -> Vec<Mode> {
        sizes.iter().map(|&(w, h)| mode(w, h, 60)).collect()
    }

    /// downscale = auto 와 같은 기준
    fn auto(w: u32, h: u32) -> bool {
        w.max(h) <= 3200 && w.min(h) <= 2160
    }

    fn pick(base: (u32, u32), screen: (u16, u16), modes: &[Mode]) -> Option<(u32, u32)> {
        choose(&mode(base.0, base.1, 60), screen, modes, auto).map(|m| (m.width, m.height))
    }

    const COMMON: [(u32, u32); 10] = [
        (3840, 2160),
        (2880, 1800),
        (1920, 1200),
        (1920, 1080),
        (1680, 1050),
        (1600, 900),
        (1366, 768),
        (1280, 1024),
        (1280, 720),
        (800, 600),
    ];

    #[test]
    fn picks_the_screen_size_of_the_device() {
        let all = list(&COMMON);
        assert_eq!(pick((3840, 2160), (1680, 1050), &all), Some((1680, 1050)));
        assert_eq!(pick((3840, 2160), (1920, 1080), &all), Some((1920, 1080)));
        // 꼭 같은 크기가 없어도 한쪽이 꽉 차면 확대 없이 보인다. 넓은 쪽을 고른다
        assert_eq!(pick((3840, 2160), (1920, 1200), &list(&[(1920, 1080), (1280, 720)])), Some((1920, 1080)));
        assert_eq!(pick((3840, 2160), (2880, 1864), &all), Some((2880, 1800)));
        // 1366x768 화면에 1360x768 은 거의 그대로다
        assert_eq!(pick((1920, 1080), (1366, 768), &list(&[(1360, 768), (1280, 720)])), Some((1360, 768)));
        // 세로만 넘쳐도 맞춘다
        assert_eq!(pick((1920, 1200), (1920, 1080), &all), Some((1920, 1080)));
    }

    #[test]
    fn keeps_the_resolution_when_nothing_fits() {
        let all = list(&COMMON);
        // 기기의 화면이 같거나 더 크면 올리지 않는다
        assert_eq!(pick((1920, 1080), (1920, 1080), &all), None);
        assert_eq!(pick((1920, 1080), (2880, 1800), &all), None);
        // 화면 크기를 모름
        assert_eq!(pick((1920, 1080), (0, 0), &all), None);
        assert_eq!(pick((1920, 1080), (1680, 0), &all), None);
        // 알맞은 크기가 없음 (1280x720 은 12% 확대해야 꽉 찬다)
        assert_eq!(pick((1920, 1080), (1680, 1050), &list(&[(1920, 1080), (1280, 720)])), None);
        // 너무 좁은 바탕 화면
        assert_eq!(pick((1920, 1080), (800, 600), &all), None);
        // 고른 크기도 다시 절반으로 줄여 보내게 되면 바꾸는 뜻이 없다
        assert_eq!(pick((5120, 2880), (3840, 2160), &all), None);
        // 세로로 돌린 모니터
        assert_eq!(pick((1080, 1920), (1680, 1050), &list(&[(1080, 1920), (768, 1366), (600, 800)])), None);
        assert_eq!(choose(&mode(1920, 1080, 60), (1680, 1050), &[Mode::default()], auto), None);
    }

    #[test]
    fn prefers_same_refresh_rate_and_wider_desktop() {
        let modes = [mode(1680, 1050, 60), mode(1680, 1050, 144), mode(1680, 1050, 120)];
        let hz = |base| choose(&mode(1920, 1080, base), (1680, 1050), &modes, auto).unwrap().hz;
        assert_eq!((hz(60), hz(144), hz(165), hz(100)), (60, 144, 144, 120));

        // 같은 픽셀 수면 바탕 화면이 넓은 쪽. HiDPI 로 바탕 화면이 너무 좁아지는 모드는 빼고
        let modes = [hidpi(3008, 1692), mode(3008, 1692, 60), hidpi(1920, 1080)];
        let m = choose(&hidpi(6016, 3384), (3024, 1964), &modes, auto).unwrap();
        assert_eq!((m.width, m.desk_w), (3008, 3008));
        assert_eq!(choose(&hidpi(6016, 3384), (1920, 1200), &modes, auto), None);
        let m = choose(&hidpi(6016, 3384), (3024, 1964), &modes[..1], auto).unwrap();
        assert_eq!((m.width, m.desk_w), (3008, 1504));
    }

    #[derive(Default)]
    struct Fake {
        now: RefCell<HashMap<String, Mode>>,
        sets: Cell<u32>,
        broken: Cell<bool>,
    }

    impl Fake {
        fn put(&self, monitor: &str, m: Mode) {
            self.now.borrow_mut().insert(monitor.into(), m);
        }
    }

    impl Display for Fake {
        fn current(&self, monitor: &str) -> Option<Mode> {
            self.now.borrow().get(monitor).copied()
        }
        fn modes(&self, _: &str) -> Vec<Mode> {
            list(&COMMON)
        }
        fn set(&self, monitor: &str, m: &Mode) -> Result<(), String> {
            if self.broken.get() {
                return Err("시험".into());
            }
            self.sets.set(self.sets.get() + 1);
            // 요청한 주사율과 조금 다르게 읽히는 모니터가 있다
            self.put(monitor, Mode { hz: m.hz - 1, ..*m });
            Ok(())
        }
    }

    fn setup() -> Resolution<Fake> {
        let r = Resolution::<Fake>::default();
        r.display.put("A", mode(3840, 2160, 60));
        r.display.put("B", mode(1920, 1200, 60));
        r
    }

    fn size(r: &Resolution<Fake>, monitor: &str) -> (u32, u32) {
        r.display.current(monitor).map(|m| (m.width, m.height)).unwrap()
    }

    #[test]
    fn changes_and_restores_after_a_while() {
        let mut r = setup();
        let t = Instant::now();
        let at = |s| t + Duration::from_secs(s);
        assert_eq!(r.fit("A", (1680, 1050), auto), ["접속한 기기에 맞게 해상도를 바꿨습니다: 3840x2160 → 1680x1050"]);
        assert_eq!(size(&r, "A"), (1680, 1050));
        assert!(r.tick(at(100), true, false).is_empty()); // 연결 중에는 그대로
        assert!(r.tick(at(101), false, false).is_empty());
        assert!(r.tick(at(105), false, false).is_empty());
        assert!(r.tick(at(105), true, false).is_empty()); // 다시 붙으면 처음부터 다시 센다
        assert!(r.tick(at(107), false, false).is_empty());
        assert_eq!(size(&r, "A"), (1680, 1050));
        assert_eq!(r.tick(at(112), false, false), ["해상도를 원래대로 되돌렸습니다: 3840x2160"]);
        assert_eq!(size(&r, "A"), (3840, 2160));
        assert!(r.tick(at(200), false, false).is_empty());
        assert_eq!(r.display.sets.get(), 2);
    }

    #[test]
    fn turning_sharing_off_restores_at_once() {
        let mut r = setup();
        r.fit("A", (1680, 1050), auto);
        assert_eq!(r.tick(Instant::now(), true, true).len(), 1);
        assert_eq!(size(&r, "A"), (3840, 2160));
    }

    #[test]
    fn next_device_starts_from_the_original() {
        let mut r = setup();
        r.fit("A", (1680, 1050), auto);
        assert!(r.fit("A", (1680, 1050), auto).is_empty()); // 같은 기기가 다시 붙으면 할 일이 없다
        assert_eq!(r.display.sets.get(), 1);
        r.fit("A", (1920, 1080), auto); // 더 큰 기기
        assert_eq!(size(&r, "A"), (1920, 1080));
        // 맞출 필요가 없는 기기, 설정을 껐거나 이 기능을 모르는 기기
        for screen in [(3840, 2160), (0, 0)] {
            r.fit("A", (1680, 1050), auto);
            assert_eq!(r.fit("A", screen, auto), ["해상도를 원래대로 되돌렸습니다: 3840x2160"]);
            assert_eq!(size(&r, "A"), (3840, 2160));
        }
        // 바꾼 적이 없으면 아무것도 하지 않는다
        let n = r.display.sets.get();
        assert!(r.fit("A", (0, 0), auto).is_empty());
        assert_eq!(r.display.sets.get(), n);
    }

    #[test]
    fn only_the_shown_monitor_is_changed() {
        let mut r = setup();
        r.fit("A", (1680, 1050), auto);
        assert_eq!(r.fit("B", (1680, 1050), auto).len(), 2);
        assert_eq!((size(&r, "A"), size(&r, "B")), ((3840, 2160), (1680, 1050)));
        r.display.now.borrow_mut().remove("B"); // 모니터를 뽑음
        assert!(r.tick(Instant::now(), false, true).is_empty());
        assert!(r.changed.is_empty());
    }

    #[test]
    fn a_resolution_chosen_by_hand_is_kept() {
        let mut r = setup();
        r.fit("A", (1680, 1050), auto);
        r.display.put("A", mode(1920, 1080, 60));
        assert!(r.tick(Instant::now(), false, true).is_empty());
        assert_eq!(size(&r, "A"), (1920, 1080));
        // 다음 연결에서는 직접 고른 해상도가 기준이 된다
        r.fit("A", (1680, 1050), auto);
        r.tick(Instant::now(), false, true);
        assert_eq!(size(&r, "A"), (1920, 1080));
    }

    #[test]
    fn failures_leave_everything_as_it_was() {
        let mut r = setup();
        let t = Instant::now();
        r.display.broken.set(true);
        assert!(r.fit("A", (1680, 1050), auto).is_empty());
        assert!(r.changed.is_empty());
        // 되돌리지 못하면 5초마다 다시 해 본다
        r.display.broken.set(false);
        r.fit("A", (1680, 1050), auto);
        r.display.broken.set(true);
        assert!(r.tick(t, false, true).is_empty());
        r.display.broken.set(false);
        assert!(r.tick(t + Duration::from_secs(4), false, true).is_empty());
        assert_eq!(r.tick(t + Duration::from_secs(5), false, true).len(), 1);
        assert_eq!(size(&r, "A"), (3840, 2160));
    }

    #[test]
    fn restarted_host_restores() {
        let file = std::env::temp_dir().join(format!("miles-resolution-{}", std::process::id()));
        let _ = std::fs::remove_file(&file);
        let mut r = setup();
        r.set_file(file.clone());
        r.fit("A", (1680, 1050), auto);
        // 호스트가 갑자기 꺼졌다 다시 켜짐
        let mut again = Resolution::<Fake>::default();
        again.display.put("A", r.display.current("A").unwrap());
        again.set_file(file.clone());
        assert_eq!(again.changed, r.changed);
        assert_eq!(again.tick(Instant::now(), false, true).len(), 1);
        assert_eq!(size(&again, "A"), (3840, 2160));
        assert!(!file.exists());
        // 깨진 내용은 무시한다
        std::fs::write(&file, "A\t1 2 3\t4\nB\n\n").unwrap();
        let mut broken = setup();
        broken.set_file(file.clone());
        assert!(broken.changed.is_empty());
        let _ = std::fs::remove_file(&file);
    }
}
