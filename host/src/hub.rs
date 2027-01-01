//! 접속 관리 + 대시보드용 상태 기록.
//!
//! 제어 규칙
//! - 한 번에 한 기기만 제어한다.
//! - 다른 기기가 제어 중이면 새 기기는 '대기'한다 (연결은 유지, 화면·입력 없음).
//!   제어 중인 기기의 연결이 끝나면 먼저 기다린 기기부터 자동으로 제어권을 받는다.
//! - 같은 기기(같은 주소)에서 다시 접속했는데 이전 연결이 응답하지 않으면(네트워크 끊김 후 재접속)
//!   이전 연결을 대신한다. 이전 연결이 살아 있으면(같은 기기에서 창을 두 개 연 경우) 새 연결도 대기한다.
//!
//! 상태 파일(상태 폴더의 host-status.json, Windows: %LOCALAPPDATA%\Miles_Desktop)은 Miles Desktop 대시보드가 읽는다.
//! 제어 중에는 1초마다, 평소에는 2초마다, 그리고 상태가 바뀌면 바로 기록한다.

use std::collections::VecDeque;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use miles_common::{autofit, log, now_ms, presence};

use crate::headless::{Due, Headless};
use crate::platform::display::System;
use crate::platform::virtual_monitor::Virtual;
use crate::resolution::Resolution;
use crate::session::Shared;

/// 이전 연결을 '응답 없음'으로 보는 기준. 정상 연결은 2초마다 핑을 보낸다
const STALE_MS: u64 = 3000;

pub enum Claim {
    /// 제어권 획득. 같은 기기의 이전 연결이 있으면 함께 반환 (종료시킬 것)
    Granted(Option<Arc<Shared>>),
    /// 다른 기기가 사용 중이거나 먼저 기다리고 있음
    Busy,
}

#[derive(Default)]
pub struct Hub {
    active: Mutex<Option<Arc<Shared>>>,
    waiting: Mutex<Vec<SocketAddr>>,
    /// 대시보드에서 '끄기' 상태
    pub disabled: AtomicBool,
    /// '최적 해상도 자동 선택' 설정이 켜져 있음
    pub auto_resolution: AtomicBool,
    resolution: Mutex<Resolution<System>>,
    headless: Mutex<Headless<Virtual>>,
    /// 대기 포트를 열 수 없음 등 문제 설명 (없으면 빈 문자열)
    note: Mutex<String>,
    events: Mutex<VecDeque<(u64, &'static str, String)>>,
    /// 상태가 바뀌어 상태 파일을 바로 다시 써야 함
    changed: Mutex<bool>,
    changed_cv: Condvar,
    /// 상태 폴더 (호스트/클라이언트 동시 사용 방지 표시 파일 위치)
    state_dir: OnceLock<PathBuf>,
}

impl Hub {
    /// 로그 + 대시보드 '최근 활동'에 기록
    pub fn event(&self, kind: &'static str, text: String) {
        log!("{text}");
        let mut e = self.events.lock().unwrap();
        e.push_back((now_ms(), kind, text));
        while e.len() > 40 {
            e.pop_front();
        }
        drop(e);
        self.touch();
    }

    /// 상태 파일을 바로 다시 쓰게 한다
    fn touch(&self) {
        *self.changed.lock().unwrap() = true;
        self.changed_cv.notify_all();
    }

    /// 상태가 바뀌거나 `every` 가 지날 때까지 기다린다
    fn wait_change(&self, every: Duration) {
        let c = self.changed.lock().unwrap();
        let (mut c, _) = self.changed_cv.wait_timeout_while(c, every, |c| !*c).unwrap();
        *c = false;
    }

    pub fn set_state_dir(&self, dir: PathBuf) {
        self.resolution.lock().unwrap().set_file(dir.join("resolution-changed"));
        let _ = self.state_dir.set(dir);
    }

    /// 이 기기에서 다른 기기로의 연결 창이 열려 있으면 true (그동안은 원격 제어를 받지 않는다)
    pub fn local_client_busy(&self) -> bool {
        self.state_dir.get().is_some_and(|d| presence::client_active(d))
    }

    fn mark_live(&self, live: bool) {
        if let Some(d) = self.state_dir.get() {
            if live {
                presence::mark_host_live(d);
            } else {
                presence::clear_host_live(d);
            }
        }
    }

    /// `sh` 의 기기 화면 크기에 맞게 모니터의 해상도를 바꾼다. (0, 0) 이면 원래대로. 반환: 바꿨는지
    pub fn fit_resolution(&self, sh: &Shared, monitor: &str, screen: (u16, u16), as_is: impl Fn(u32, u32) -> bool) -> bool {
        // 맥의 가상 모니터는 해상도를 바꾸면 호스트가 끝날 때까지 뺄 수 없다
        if cfg!(target_os = "macos") && self.virtual_monitor().as_deref() == Some(monitor) {
            return false;
        }
        let mut r = self.resolution.lock().unwrap();
        // 끝난 연결이 다음 연결에 맞춘 해상도를 되돌리지 않도록
        if sh.stop.load(Ordering::SeqCst) {
            return false;
        }
        let notes = r.fit(monitor, screen, as_is);
        drop(r);
        self.resolution_events(notes)
    }

    /// 꽂아 둔 가상 모니터의 이름
    pub fn virtual_monitor(&self) -> Option<String> {
        self.headless.lock().unwrap().plugged().map(str::to_string)
    }

    /// 모니터가 없어졌거나 돌아와서 가상 모니터를 꽂거나 뺄 때인지 (연결해 있는 동안 1초마다 부른다).
    /// `drawn` = 모니터가 없는데도 오고 있는 화면의 크기
    pub fn monitor_due(&self, drawn: Option<(u32, u32)>) -> Due {
        self.headless.lock().unwrap().due(Instant::now(), drawn)
    }

    /// `sh` 의 기기에 맞는 가상 모니터를 꽂는다. 몇 초 걸린다
    pub fn plug_in_monitor(&self, sh: &Shared) {
        let exact = self.auto_resolution.load(Ordering::Relaxed);
        let plugged = self.headless.lock().unwrap().plug_in(sh.screen(), exact);
        match plugged {
            Ok((w, h)) => self.event("res", format!("모니터가 없어서 가상 모니터를 켰습니다: {w}x{h}")),
            Err(e) => self.event("error", format!("가상 모니터를 켜지 못했습니다: {e}")),
        }
    }

    pub fn unplug_monitor(&self) {
        self.headless.lock().unwrap().unplug();
        self.event("res", "모니터가 다시 연결되어 가상 모니터를 껐습니다".into());
    }

    /// 모니터가 없어서 화면을 보내지 못했다. 윈도우에서는 가상 모니터를 설치하면 된다고 알려 준다
    pub fn no_monitor(&self) {
        if cfg!(windows) && !self.headless.lock().unwrap().ready() {
            let why = "모니터가 꺼져 있거나 연결되어 있지 않아서 화면을 보내지 못했습니다";
            self.event("error", format!("{why}. 설치 프로그램을 다시 실행해 가상 모니터를 설치하면 모니터 없이도 쓸 수 있습니다"));
        }
    }

    /// 설정을 읽고, 연결이 끝났으면 바꿔 둔 해상도를 되돌리고 가상 모니터를 뺀다 (주 루프가 계속 부른다)
    pub fn check_monitors(&self) {
        let Some(dir) = self.state_dir.get() else { return };
        self.auto_resolution.store(autofit::enabled(dir), Ordering::Relaxed);
        let active = self.holder().is_some();
        let off = self.disabled.load(Ordering::SeqCst);
        let notes = self.resolution.lock().unwrap().tick(Instant::now(), active, off);
        self.resolution_events(notes);
        // 지금 꽂는 중이면 기다리지 않고 다음에 본다
        let unplugged = self.headless.try_lock().is_ok_and(|mut h| h.tick(Instant::now(), active, off));
        if unplugged {
            self.event("res", "가상 모니터를 껐습니다".into());
        }
    }

    fn resolution_events(&self, notes: Vec<String>) -> bool {
        let any = !notes.is_empty();
        for text in notes {
            self.event("res", text);
        }
        any
    }

    pub fn set_note(&self, s: &str) {
        *self.note.lock().unwrap() = s.to_string();
        self.touch();
    }

    pub fn claim(&self, sh: &Arc<Shared>) -> Claim {
        let mut a = self.active.lock().unwrap();
        let mut w = self.waiting.lock().unwrap();
        let me = sh.peer;
        match a.as_ref() {
            // 같은 기기의 재접속 (이전 연결은 응답 없음): 이전 연결을 대신한다
            Some(cur) if cur.peer.ip() == me.ip() && cur.idle_ms() > STALE_MS => {
                w.retain(|p| *p != me);
                self.mark_live(true);
                Claim::Granted(a.replace(sh.clone()))
            }
            Some(_) => {
                if !w.contains(&me) {
                    w.push(me);
                }
                Claim::Busy
            }
            None => {
                // 먼저 기다린 기기가 있으면 순서를 지킨다
                if w.first().is_some_and(|first| *first != me) {
                    if !w.contains(&me) {
                        w.push(me);
                    }
                    return Claim::Busy;
                }
                w.retain(|p| *p != me);
                *a = Some(sh.clone());
                self.mark_live(true);
                Claim::Granted(None)
            }
        }
    }

    pub fn release(&self, sh: &Arc<Shared>) {
        let mut a = self.active.lock().unwrap();
        if a.as_ref().is_some_and(|x| Arc::ptr_eq(x, sh)) {
            *a = None;
            self.mark_live(false);
        }
    }

    pub fn leave_waiting(&self, peer: SocketAddr) {
        self.waiting.lock().unwrap().retain(|p| *p != peer);
    }

    pub fn holder(&self) -> Option<SocketAddr> {
        self.active.lock().unwrap().as_ref().map(|s| s.peer)
    }

    /// 끄기: 제어 중인 연결을 끊는다 (대기 중인 연결은 각자 곧 스스로 종료)
    pub fn kick_all(&self) {
        if let Some(s) = self.active.lock().unwrap().take() {
            s.shutdown();
            self.mark_live(false);
        }
    }
}

/// 화면에 보여 줄 기기 이름. 모르면 주소 그대로
pub fn device_name(ip: std::net::IpAddr) -> String {
    if ip.is_loopback() {
        return "이 PC".into();
    }
    miles_common::tailscale::device_name(ip).unwrap_or_else(|| ip.to_string())
}

fn esc(s: &str) -> String {
    let mut o = String::with_capacity(s.len() + 2);
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            '\t' => o.push_str("\\t"),
            c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o
}

/// 상태 파일을 기록하는 스레드. (대시보드는 5초, 0.6.0 까지는 4초 넘게 갱신이 없으면 호스트가 꺼진 것으로 본다)
pub fn spawn_status_writer(hub: Arc<Hub>, path: PathBuf, port: u16, host_name: String) {
    std::thread::Builder::new()
        .name("status".into())
        .spawn(move || {
            if let Some(dir) = path.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let tmp = path.with_extension("json.tmp");
            let pid = std::process::id();
            let started = now_ms();
            let mut rate = Rate::default();
            // macOS: 로그 크기 관리 (10분마다)
            #[cfg(target_os = "macos")]
            let mut trimmed: Option<Instant> = None;
            loop {
                #[cfg(target_os = "macos")]
                if trimmed.is_none_or(|t| t.elapsed() > Duration::from_secs(600)) {
                    trimmed = Some(Instant::now());
                    if let Some(d) = hub.state_dir.get() {
                        crate::platform::sys::trim_log(d);
                    }
                }
                let active = {
                    // 잠근 채로 표시한다: 방금 끝난 연결의 표시를 되살리지 않도록
                    let a = hub.active.lock().unwrap();
                    if a.is_some() {
                        hub.mark_live(true);
                    }
                    a.clone()
                };
                let client_busy = hub.local_client_busy();
                let active_json = match &active {
                    Some(s) => {
                        let (fps, kbps) = rate.update(
                            s.since_ms.load(Ordering::Relaxed),
                            s.frames.load(Ordering::Relaxed),
                            s.bytes.load(Ordering::Relaxed),
                            Instant::now(),
                        );
                        let (w, h) = *s.size.lock().unwrap();
                        let rtt = *s.rtt_ms.lock().unwrap();
                        format!(
                            "{{\"addr\":\"{}\",\"since\":{},\"rtt\":{:.1},\"fps\":{:.1},\"kbps\":{:.0},\"w\":{},\"h\":{}}}",
                            s.peer.ip(),
                            s.since_ms.load(Ordering::Relaxed),
                            rtt,
                            fps,
                            kbps,
                            w,
                            h
                        )
                    }
                    None => "null".to_string(),
                };
                let waiting: Vec<String> =
                    hub.waiting.lock().unwrap().iter().map(|p| format!("\"{}\"", p.ip())).collect();
                let events: Vec<String> = hub
                    .events
                    .lock()
                    .unwrap()
                    .iter()
                    .map(|(t, k, m)| format!("{{\"t\":{t},\"k\":\"{k}\",\"m\":\"{}\"}}", esc(m)))
                    .collect();
                let note = hub.note.lock().unwrap().clone();
                let state = if hub.disabled.load(Ordering::Relaxed) {
                    "off"
                } else if !note.is_empty() {
                    "error"
                } else {
                    "on"
                };
                let json = format!(
                    "{{\"version\":\"{}\",\"pid\":{pid},\"started\":{started},\"updated\":{},\"state\":\"{state}\",\
                     \"note\":\"{}\",\"port\":{port},\"host\":\"{}\",\"active\":{active_json},\"clientBusy\":{client_busy},\"waiting\":[{}],\"events\":[{}]}}",
                    env!("CARGO_PKG_VERSION"),
                    now_ms(),
                    esc(&note),
                    esc(&host_name),
                    waiting.join(","),
                    events.join(",")
                );
                if std::fs::write(&tmp, json).is_ok() {
                    let _ = std::fs::rename(&tmp, &path);
                }
                hub.wait_change(Duration::from_secs(if active.is_some() { 1 } else { 2 }));
            }
        })
        .expect("status thread");
}

/// 초당 프레임 수와 전송량(kbps) 계산
#[derive(Default)]
struct Rate {
    /// (세션 시작 시각, 프레임 수, 바이트 수, 잰 시각)
    prev: Option<(u64, u64, u64, Instant)>,
    last: (f64, f64),
}

impl Rate {
    fn update(&mut self, session: u64, frames: u64, bytes: u64, now: Instant) -> (f64, f64) {
        match self.prev {
            Some((s, pf, pb, pt)) if s == session => {
                let dt = now.saturating_duration_since(pt).as_secs_f64();
                if dt < 0.5 {
                    return self.last; // 상태가 바뀌어 바로 다시 쓰는 중: 너무 짧은 시간으로 나누면 값이 튄다
                }
                let (f, b) = (frames.saturating_sub(pf) as f64, bytes.saturating_sub(pb) as f64);
                self.last = (f / dt, b * 8.0 / 1000.0 / dt);
            }
            _ => self.last = (0.0, 0.0),
        }
        self.prev = Some((session, frames, bytes, now));
        self.last
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn addr(s: &str) -> SocketAddr {
        s.parse().unwrap()
    }

    fn granted(c: Claim) -> bool {
        matches!(c, Claim::Granted(_))
    }

    #[test]
    fn rate_per_second() {
        let t = Instant::now();
        let at = |ms: u64| t + Duration::from_millis(ms);
        let mut r = Rate::default();
        assert_eq!(r.update(1, 100, 1000, at(0)), (0.0, 0.0)); // 처음에는 알 수 없음
        assert_eq!(r.update(1, 160, 126_000, at(1000)), (60.0, 1000.0));
        assert_eq!(r.update(1, 161, 126_100, at(1010)), (60.0, 1000.0)); // 너무 짧으면 이전 값
        assert_eq!(r.update(1, 190, 126_000, at(2000)), (30.0, 0.0));
        assert_eq!(r.update(2, 5, 10, at(3000)), (0.0, 0.0)); // 새 연결은 처음부터
    }

    #[test]
    fn status_is_rewritten_at_once_on_change() {
        let hub = Arc::new(Hub::default());
        hub.event("on", "시험".into());
        let t = Instant::now();
        hub.wait_change(Duration::from_secs(5)); // 이미 바뀌었으면 기다리지 않는다
        assert!(t.elapsed() < Duration::from_secs(1));
        let t = Instant::now();
        hub.wait_change(Duration::from_millis(50)); // 바뀐 것이 없으면 정해진 시간만
        assert!(t.elapsed() >= Duration::from_millis(45));
    }

    #[test]
    fn one_device_at_a_time_and_fifo() {
        let hub = Hub::default();
        let mac = Shared::for_test(addr("100.1.1.1:5000"));
        let b = Shared::for_test(addr("100.2.2.2:6000"));
        let c = Shared::for_test(addr("100.3.3.3:7000"));

        // 비어 있으면 바로 제어
        assert!(granted(hub.claim(&mac)));
        // 다른 기기는 대기 (B 먼저, 그다음 C)
        assert!(!granted(hub.claim(&b)));
        assert!(!granted(hub.claim(&c)));
        assert_eq!(*hub.waiting.lock().unwrap(), vec![b.peer, c.peer]);

        // 제어 중인 기기가 나가도, 먼저 기다린 B 보다 C 가 먼저 가져갈 수 없다
        hub.release(&mac);
        assert!(!granted(hub.claim(&c)));
        assert!(granted(hub.claim(&b)));
        assert_eq!(*hub.waiting.lock().unwrap(), vec![c.peer]);

        // B 가 끝나면 C 차례
        hub.release(&b);
        assert!(granted(hub.claim(&c)));
        assert!(hub.waiting.lock().unwrap().is_empty());
    }

    #[test]
    fn same_device_reconnect_replaces() {
        let hub = Hub::default();
        let first = Shared::for_test(addr("100.1.1.1:5000"));
        let again = Shared::for_test(addr("100.1.1.1:5001"));
        assert!(granted(hub.claim(&first)));
        match hub.claim(&again) {
            Claim::Granted(Some(old)) => assert!(Arc::ptr_eq(&old, &first)),
            _ => panic!("같은 기기의 재접속은 이전 연결을 대신해야 함"),
        }
        // 이전 연결의 정리(release)가 새 연결을 지우면 안 된다
        hub.release(&first);
        assert_eq!(hub.holder(), Some(again.peer));
    }

    #[test]
    fn same_device_second_window_waits() {
        let hub = Hub::default();
        let first = Shared::for_test(addr("100.1.1.1:5000"));
        first.last_rx.store(now_ms(), Ordering::Relaxed); // 살아 있는 연결
        let second = Shared::for_test(addr("100.1.1.1:5001"));
        assert!(granted(hub.claim(&first)));
        assert!(!granted(hub.claim(&second)), "살아 있는 연결을 같은 기기의 다른 창이 빼앗으면 안 됨");
        hub.release(&first);
        assert!(granted(hub.claim(&second)));
    }

    #[test]
    fn waiter_that_leaves_does_not_block_queue() {
        let hub = Hub::default();
        let mac = Shared::for_test(addr("100.1.1.1:5000"));
        let b = Shared::for_test(addr("100.2.2.2:6000"));
        let c = Shared::for_test(addr("100.3.3.3:7000"));
        assert!(granted(hub.claim(&mac)));
        assert!(!granted(hub.claim(&b)));
        assert!(!granted(hub.claim(&c)));
        hub.leave_waiting(b.peer);
        hub.release(&mac);
        assert!(granted(hub.claim(&c)));
    }

    #[test]
    fn json_escape() {
        assert_eq!(esc("a\"b\\c\n"), "a\\\"b\\\\c\\n");
    }
}
