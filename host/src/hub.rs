//! 접속 관리 + 대시보드용 상태 기록.
//!
//! 제어 규칙
//! - 한 번에 한 기기만 제어한다.
//! - 다른 기기가 제어 중이면 새 기기는 '대기'한다 (연결은 유지, 화면·입력 없음).
//!   제어 중인 기기의 연결이 끝나면 먼저 기다린 기기부터 자동으로 제어권을 받는다.
//! - 같은 기기(같은 주소)에서 다시 접속했는데 이전 연결이 응답하지 않으면(네트워크 끊김 후 재접속)
//!   이전 연결을 대신한다. 이전 연결이 살아 있으면(같은 기기에서 창을 두 개 연 경우) 새 연결도 대기한다.
//!
//! 상태 파일(상태 폴더의 host-status.json, Windows: %LOCALAPPDATA%\Miles_Desktop)은 1초마다 갱신되며
//! Miles Desktop 대시보드가 읽는다.

use std::collections::VecDeque;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use miles_common::{log, presence};

use crate::session::Shared;

/// 이전 연결을 '응답 없음'으로 보는 기준. 정상 연결은 2초마다 핑을 보낸다
const STALE_MS: u64 = 3000;

pub fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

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
    /// 대기 포트를 열 수 없음 등 문제 설명 (없으면 빈 문자열)
    note: Mutex<String>,
    events: Mutex<VecDeque<(u64, &'static str, String)>>,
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
    }

    pub fn set_state_dir(&self, dir: PathBuf) {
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

    pub fn set_note(&self, s: &str) {
        *self.note.lock().unwrap() = s.to_string();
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

/// 주소 → Tailscale 기기 이름 (관리 페이지에 보이는 이름). 모르면 주소 그대로
pub fn device_name(ip: std::net::IpAddr) -> String {
    if ip.is_loopback() {
        return "이 PC".into();
    }
    let ip_s = ip.to_string();
    let Some(mut cmd) = crate::platform::sys::tailscale_command() else { return ip_s };
    let Ok(out) = cmd.args(["status", "--json"]).output() else { return ip_s };
    let Ok(j) = serde_json::from_slice::<serde_json::Value>(&out.stdout) else { return ip_s };
    let peers = j["Peer"].as_object().into_iter().flat_map(|m| m.values());
    for n in peers {
        let has = n["TailscaleIPs"].as_array().is_some_and(|a| a.iter().any(|v| v.as_str() == Some(&ip_s)));
        if has {
            let first = n["DNSName"].as_str().unwrap_or("").split('.').next().unwrap_or("");
            if !first.is_empty() {
                return first.to_string();
            }
        }
    }
    ip_s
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

/// 상태 파일을 1초마다 기록하는 스레드.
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
            // (세션 포인터, 프레임 수, 바이트 수, 시각) — 초당 프레임/대역폭 계산용
            let mut prev: Option<(usize, u64, u64, Instant)> = None;
            let mut tick = 0u32;
            loop {
                tick = tick.wrapping_add(1);
                // macOS: 로그 크기 관리 (10분마다)
                #[cfg(target_os = "macos")]
                if tick % 600 == 1 {
                    if let Some(d) = hub.state_dir.get() {
                        crate::platform::sys::trim_log(d);
                    }
                }
                let active = hub.active.lock().unwrap().clone();
                if active.is_some() {
                    hub.mark_live(true);
                }
                let client_busy = hub.local_client_busy();
                let active_json = match &active {
                    Some(s) => {
                        let key = Arc::as_ptr(s) as usize;
                        let f = s.frames.load(Ordering::Relaxed);
                        let b = s.bytes.load(Ordering::Relaxed);
                        let now = Instant::now();
                        let (fps, kbps) = match prev {
                            Some((k, pf, pb, pt)) if k == key => {
                                let dt = now.duration_since(pt).as_secs_f64().max(0.001);
                                ((f - pf) as f64 / dt, (b - pb) as f64 * 8.0 / 1000.0 / dt)
                            }
                            _ => (0.0, 0.0),
                        };
                        prev = Some((key, f, b, now));
                        let (w, h) = *s.size.lock().unwrap();
                        let rtt = *s.rtt_ms.lock().unwrap();
                        format!(
                            "{{\"addr\":\"{}\",\"since\":{},\"rtt\":{:.1},\"fps\":{:.1},\"kbps\":{:.0},\"w\":{},\"h\":{}}}",
                            s.peer.ip(),
                            s.since_ms,
                            rtt,
                            fps,
                            kbps,
                            w,
                            h
                        )
                    }
                    None => {
                        prev = None;
                        "null".to_string()
                    }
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
                std::thread::sleep(Duration::from_secs(1));
            }
        })
        .expect("status thread");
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
