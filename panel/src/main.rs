//! Miles Desktop 대시보드 (Windows, macOS).
//!
//! 한 프로그램에서 두 가지를 한다.
//! - 이 기기 공유하기(호스트): Miles_Desktop_Host 를 켜고 끄고, 지금 어떤 기기가 제어 중인지 보여준다.
//!   호스트가 1~2초마다 쓰는 상태 파일(host-status.json)과 '꺼짐' 표시 파일(host-disabled)로 주고받는다.
//! - 다른 기기에 연결하기(클라이언트): Tailscale 기기 목록에서 골라 연결 창(Miles_Desktop_Client)을 연다.
//!   접속 키는 기기별로 저장할 수 있다(상태 폴더의 devices.json, 나만 읽을 수 있는 위치).
//!
//! 화면은 WebView(Windows: WebView2, macOS: WKWebView)에 내장 HTML(ui.html)을 띄운다.

#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg_attr(windows, path = "sys_windows.rs")]
#[cfg_attr(target_os = "macos", path = "sys_macos.rs")]
mod sys;

#[cfg(not(any(windows, target_os = "macos")))]
compile_error!("Miles Desktop 대시보드는 Windows 와 macOS 만 지원합니다.");

use std::cell::RefCell;
use std::collections::VecDeque;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use miles_common::config::{read_text, Config};
use miles_common::proc::output_within;
use serde_json::{json, Value};
use tao::dpi::{LogicalSize, PhysicalPosition};
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy};
use tao::window::{Theme, Window, WindowBuilder};
use wry::{WebContext, WebView, WebViewBuilder};

pub const TITLE: &str = "Miles Desktop";
/// 화면 바탕색 (ui.html 의 --bg 와 같게): 다크 / 라이트
pub const BASE: (u8, u8, u8) = (0x0C, 0x0B, 0x0F);
pub const BASE_LIGHT: (u8, u8, u8) = (0xF4, 0xF4, 0xF7);

/// 대시보드 테마. 상태 폴더의 `ui-theme` 파일에 "light" / "dark" 로 저장 (기본: 다크)
fn load_light(paths: &Paths) -> bool {
    std::fs::read_to_string(paths.state_dir.join("ui-theme")).is_ok_and(|s| s.trim() == "light")
}

fn save_light(paths: &Paths, light: bool) {
    let _ = std::fs::create_dir_all(&paths.state_dir);
    let _ = std::fs::write(paths.state_dir.join("ui-theme"), if light { "light" } else { "dark" });
}

/// 화면 언어 (ui.html 의 LANGS 와 같은 순서). 연결 창(Miles_Desktop_Client --lang)도 같은 코드를 쓴다
pub const LANGS: [&str; 8] = ["ko", "zh", "ja", "en", "ru", "es", "de", "fr"];

/// 대시보드 언어. 상태 폴더의 `ui-lang` 파일 (기본: 한국어)
fn load_lang(paths: &Paths) -> &'static str {
    let s = std::fs::read_to_string(paths.state_dir.join("ui-lang")).unwrap_or_default();
    let s = s.trim().to_ascii_lowercase();
    LANGS.iter().copied().find(|l| *l == s).unwrap_or("ko")
}

fn save_lang(paths: &Paths, lang: &str) {
    if let Some(l) = LANGS.iter().find(|l| **l == lang) {
        let _ = std::fs::create_dir_all(&paths.state_dir);
        let _ = std::fs::write(paths.state_dir.join("ui-lang"), l);
    }
}

/// 창(제목 표시줄·바탕)을 테마에 맞춘다
fn apply_window_theme(window: &Window, light: bool) {
    window.set_theme(Some(if light { Theme::Light } else { Theme::Dark }));
    let b = if light { BASE_LIGHT } else { BASE };
    window.set_background_color(Some((b.0, b.1, b.2, 255)));
    sys::style_window(window, light);
}
const UI: &str = include_str!("ui.html");
const EXE: &str = std::env::consts::EXE_SUFFIX;

enum UserEvent {
    State(String),
}

pub struct Paths {
    pub host_dir: PathBuf,
    pub state_dir: PathBuf,
}

impl Paths {
    fn new() -> Paths {
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(Path::to_path_buf))
            .unwrap_or_else(|| PathBuf::from("."));
        // MILES_HOST_DIR / MILES_STATE_DIR: 개발·시험용 (설치된 호스트와 분리)
        let host_dir = std::env::var_os("MILES_HOST_DIR").map(PathBuf::from).unwrap_or(exe_dir);
        let state_dir = std::env::var_os("MILES_STATE_DIR").map(PathBuf::from).unwrap_or_else(sys::default_state_dir);
        Paths { host_dir, state_dir }
    }
    pub fn host_exe(&self) -> PathBuf {
        self.host_dir.join(format!("Miles_Desktop_Host{EXE}"))
    }
    fn client_exe(&self) -> PathBuf {
        self.host_dir.join(format!("Miles_Desktop_Client{EXE}"))
    }
    /// 호스트 설정 파일. Windows: 설치 폴더, macOS: 상태 폴더 (앱 안에는 쓰지 않는다)
    fn conf(&self) -> PathBuf {
        if cfg!(windows) { &self.host_dir } else { &self.state_dir }.join("Miles_Desktop_Host.conf")
    }
    pub fn log(&self) -> PathBuf {
        if cfg!(windows) { &self.host_dir } else { &self.state_dir }.join("Miles_Desktop_Host.log")
    }
    fn flag(&self) -> PathBuf {
        self.state_dir.join("host-disabled")
    }
    fn status(&self) -> PathBuf {
        self.state_dir.join("host-status.json")
    }
    fn devices(&self) -> PathBuf {
        self.state_dir.join("devices.json")
    }
    fn viewer_log(&self, id: u32) -> PathBuf {
        self.state_dir.join("viewers").join(format!("viewer-{id}.log"))
    }
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

// ── 이 기기 공유하기 (호스트) ──────────────────────────

/// 호스트 설정의 접속 키와 포트 (호스트와 같은 방법으로 읽는다)
fn read_conf(p: &Path) -> (String, u16) {
    let conf = Config::load(p).unwrap_or_default();
    let port = conf.str("listen").and_then(|l| l.rsplit(':').next()?.parse().ok());
    (conf.string_or("key", ""), port.unwrap_or(miles_common::DEFAULT_PORT))
}

fn host_status(paths: &Paths) -> (Value, bool) {
    let v = std::fs::read(paths.status())
        .ok()
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        .unwrap_or(Value::Null);
    // 호스트는 늦어도 2초마다 기록한다: 5초 넘게 갱신이 없으면 실행 중이 아님
    let fresh = v["updated"].as_u64().is_some_and(|t| now_ms().saturating_sub(t) < 5000);
    (if fresh { v } else { Value::Null }, fresh)
}

fn set_power(paths: &Paths, on: bool) {
    if !on {
        let _ = std::fs::create_dir_all(&paths.state_dir);
        let _ = std::fs::write(paths.flag(), b"off\r\n");
        return;
    }
    let _ = std::fs::remove_file(paths.flag());
    if host_status(paths).1 {
        return; // 실행 중이면 꺼짐 표시만 지우면 400ms 안에 다시 켜진다
    }
    sys::start_host(paths);
}

fn tailscale() -> Value {
    let Some(mut cmd) = sys::tailscale_command() else {
        return json!({ "state": "Missing", "devices": [] });
    };
    let Some(out) = output_within(cmd.args(["status", "--json"]), Duration::from_secs(10)) else {
        return json!({ "state": "Unknown", "devices": [] });
    };
    // tailscale 출력은 UTF-8 (기기 이름에 한글이 있을 수 있음)
    let Ok(j) = serde_json::from_slice::<Value>(&out) else {
        return json!({ "state": "Stopped", "devices": [] });
    };
    let ipv4 = |n: &Value| -> String {
        n["TailscaleIPs"]
            .as_array()
            .and_then(|a| a.iter().filter_map(Value::as_str).find(|s| !s.contains(':')))
            .unwrap_or("")
            .to_string()
    };
    // 관리 페이지에 보이는 기기 이름 = DNS 이름의 첫 부분
    let name = |n: &Value| -> String {
        let dns = n["DNSName"].as_str().unwrap_or("");
        let first = dns.split('.').next().unwrap_or("");
        if !first.is_empty() {
            first.to_string()
        } else {
            n["HostName"].as_str().unwrap_or("").to_string() // 비어 있으면 화면이 "기기" 로 보여 준다
        }
    };
    let mut devices = Vec::new();
    if let Some(peers) = j["Peer"].as_object() {
        for n in peers.values() {
            let ip = ipv4(n);
            if ip.is_empty() {
                continue;
            }
            devices.push(json!({
                "name": name(n),
                "ip": ip,
                "os": n["OS"].as_str().unwrap_or(""),
                "online": n["Online"].as_bool().unwrap_or(false),
                "direct": !n["CurAddr"].as_str().unwrap_or("").is_empty(),
                "relay": n["Relay"].as_str().unwrap_or(""),
                "lastSeen": n["LastSeen"].as_str().unwrap_or(""),
            }));
        }
    }
    json!({
        "state": j["BackendState"].as_str().unwrap_or("Unknown"),
        "selfIp": ipv4(&j["Self"]),
        "selfName": name(&j["Self"]),
        "devices": devices,
    })
}

// ── 다른 기기에 연결하기 (클라이언트) ──────────────────

/// 저장된 기기 (host = 주소, key = 접속 키)
#[derive(Clone)]
struct Saved {
    host: String,
    name: String,
    key: String,
}

/// 예전 버전 클라이언트 설정(client.conf)의 접속 주소/키.
/// 저장된 기기 목록이 아직 없을 때 한 번 가져와서, 업데이트 후에도 바로 연결할 수 있게 한다.
fn legacy_client_conf() -> Option<Saved> {
    // 예전 이름(RemoteDesk) 시절의 위치와 지금 위치를 차례로 본다
    let candidates = if cfg!(windows) {
        let base = PathBuf::from(std::env::var_os("APPDATA")?);
        [base.join("Miles_Desktop").join("client.conf"), base.join("RemoteDesk").join("client.conf")]
    } else {
        let base = PathBuf::from(std::env::var_os("HOME")?).join(".config");
        [base.join("miles_desktop").join("client.conf"), base.join("remotedesk").join("client.conf")]
    };
    let text = candidates.iter().find_map(|p| read_text(p).ok())?;
    let get = |name: &str| {
        text.lines().find_map(|l| {
            let (k, v) = l.split_once('=')?;
            (k.trim() == name).then(|| v.trim().trim_matches('"').trim().to_string())
        })
    };
    // 기본 포트는 떼어서 Tailscale 기기 목록의 주소와 맞춘다
    let host = get("host").filter(|h| !h.is_empty())?;
    let host = host.strip_suffix(":47800").map(String::from).unwrap_or(host);
    let key = get("key").filter(|k| !k.is_empty())?;
    Some(Saved { host, name: String::new(), key })
}

fn load_saved(paths: &Paths) -> Vec<Saved> {
    if !paths.devices().exists() && std::env::var_os("MILES_STATE_DIR").is_none() {
        if let Some(old) = legacy_client_conf() {
            store_saved(paths, &[old]);
        }
    }
    let v = std::fs::read(paths.devices())
        .ok()
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        .unwrap_or(Value::Null);
    v.as_array()
        .map(|a| {
            a.iter()
                .filter_map(|d| {
                    Some(Saved {
                        host: d["host"].as_str()?.to_string(),
                        name: d["name"].as_str().unwrap_or("").to_string(),
                        key: d["key"].as_str().unwrap_or("").to_string(),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

fn store_saved(paths: &Paths, list: &[Saved]) {
    let v: Vec<Value> = list.iter().map(|s| json!({ "host": s.host, "name": s.name, "key": s.key })).collect();
    let _ = std::fs::create_dir_all(&paths.state_dir);
    let _ = write_private(&paths.devices(), &serde_json::to_vec_pretty(&v).unwrap_or_default());
}

/// 나만 읽을 수 있는 파일로 쓴다. 다 쓴 다음 한 번에 바꾸므로, 중간에 꺼져도 예전 내용이 남는다
fn write_private(p: &Path, data: &[u8]) -> std::io::Result<()> {
    let tmp = p.with_extension("tmp");
    let mut f = File::create(&tmp)?;
    sys::restrict_file(&tmp);
    f.write_all(data)?;
    f.sync_all()?;
    drop(f);
    std::fs::rename(&tmp, p)
}

/// 연결 창 로그를 새 파일로 만든다. 대시보드를 다시 열면 번호가 1부터 다시 시작하는데,
/// 그 전에 열어 둔 연결 창이 같은 이름의 파일에 계속 쓰고 있을 수 있다
fn new_log(p: &Path) -> std::io::Result<File> {
    if let Some(dir) = p.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let _ = std::fs::remove_file(p);
    File::create(p)
}

/// 열려 있는 연결 창
struct Viewer {
    id: u32,
    host: String,
    name: String,
    child: Child,
    since: u64,
}

struct Client {
    paths: Paths,
    viewers: Mutex<Vec<Viewer>>,
    events: Mutex<VecDeque<Value>>,
    next_id: AtomicU32,
}

/// 화면에 보낼 알림 (화면이 code 로 지금 언어의 글을 고른다: ui.html 의 'n.*')
fn notice(code: &str) -> Value {
    json!({ "code": code })
}

impl Client {
    /// 연결 창 기록. 글은 화면이 언어에 맞춰 만든다 (k = open | close | error, name, reason)
    fn event(&self, k: &str, name: &str, reason: Option<String>) {
        let mut ev = self.events.lock().unwrap();
        ev.push_back(json!({ "t": now_ms(), "k": k, "name": name, "reason": reason }));
        while ev.len() > 40 {
            ev.pop_front();
        }
    }

    fn connect(&self, host: &str, name: &str, key: &str, remember: bool) -> Result<(), Value> {
        let host = host.trim();
        if host.is_empty() {
            return Err(notice("noAddr"));
        }
        let mut saved = load_saved(&self.paths);
        let key = if key.trim().is_empty() {
            saved.iter().find(|s| s.host == host).map(|s| s.key.clone()).unwrap_or_default()
        } else {
            key.trim().to_string()
        };
        if key.is_empty() {
            return Err(notice("noKey"));
        }
        let name = if name.trim().is_empty() { host.to_string() } else { name.trim().to_string() };
        // 이 기기가 원격 제어되는 중에는 다른 기기에 연결하지 않는다 (서로 제어하면 화면이 끝없이 겹침)
        if miles_common::presence::host_live(&self.paths.state_dir) {
            return Err(notice("hostLive"));
        }
        if self.viewers.lock().unwrap().iter().any(|v| v.host == host) {
            return Err(json!({ "code": "alreadyOpen", "name": name }));
        }
        if remember {
            saved.retain(|s| s.host != host);
            saved.push(Saved { host: host.to_string(), name: name.clone(), key: key.clone() });
            store_saved(&self.paths, &saved);
        }
        let exe = self.paths.client_exe();
        if !exe.exists() {
            return Err(json!({ "code": "noClient", "path": exe.display().to_string() }));
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let mut cmd = Command::new(&exe);
        // 접속 키는 명령줄이 아니라 환경 변수로 넘긴다 (다른 프로그램의 프로세스 목록에 보이지 않도록)
        cmd.args(["--host", host, "--name", &name, "--exit-on-fatal", "--lang", load_lang(&self.paths), "--state-dir"])
            .arg(&self.paths.state_dir)
            .env("MILES_KEY", &key)
            .current_dir(&self.paths.host_dir)
            .stdin(Stdio::null());
        if let Ok(f) = new_log(&self.paths.viewer_log(id)) {
            if let Ok(f2) = f.try_clone() {
                cmd.stdout(f2);
            }
            cmd.stderr(f);
        }
        // 개발·시험용: 연결 창에 더할 옵션 (예: --view-only)
        if let Ok(extra) = std::env::var("MILES_CLIENT_EXTRA") {
            cmd.args(extra.split_whitespace());
        }
        sys::prepare_client(&mut cmd);
        let child = cmd.spawn().map_err(|e| json!({ "code": "spawn", "err": e.to_string() }))?;
        self.event("open", &name, None);
        self.viewers.lock().unwrap().push(Viewer { id, host: host.to_string(), name, child, since: now_ms() });
        Ok(())
    }

    fn close(&self, id: u32) {
        let mut vs = self.viewers.lock().unwrap();
        if let Some(v) = vs.iter_mut().find(|v| v.id == id) {
            let _ = v.child.kill();
        }
    }

    fn forget(&self, host: &str) {
        let mut saved = load_saved(&self.paths);
        saved.retain(|s| s.host != host);
        store_saved(&self.paths, &saved);
    }

    /// 연결 창 상태 (끝난 창은 정리하고 이유를 기록)
    fn snapshot(&self) -> Value {
        let mut out = Vec::new();
        let mut ended = Vec::new();
        {
            let mut vs = self.viewers.lock().unwrap();
            vs.retain_mut(|v| {
                let lines = tail_lines(&self.paths.viewer_log(v.id));
                match v.child.try_wait() {
                    Ok(Some(_)) | Err(_) => {
                        ended.push((v.name.clone(), lines));
                        let _ = std::fs::remove_file(self.paths.viewer_log(v.id));
                        false
                    }
                    Ok(None) => {
                        let (state, text) = viewer_state(&lines);
                        out.push(json!({
                            "id": v.id, "host": v.host, "name": v.name, "since": v.since,
                            "state": state, "status": text,
                        }));
                        true
                    }
                }
            });
        }
        for (name, lines) in ended {
            match lines.iter().rev().find_map(|l| l.strip_prefix("FATAL: ")) {
                Some(reason) => self.event("error", &name, Some(reason.to_string())),
                None => self.event("close", &name, None),
            }
        }
        let saved: Vec<Value> =
            load_saved(&self.paths).iter().map(|s| json!({ "host": s.host, "name": s.name })).collect();
        json!({
            "viewers": out,
            "saved": saved,
            "events": self.events.lock().unwrap().iter().cloned().collect::<Vec<_>>(),
            "clientInstalled": self.paths.client_exe().exists(),
        })
    }
}

/// 로그 파일의 마지막 줄들 (시간 표시 "[  1.234] " 는 뗀다)
fn tail_lines(p: &Path) -> Vec<String> {
    let Ok(mut f) = File::open(p) else { return Vec::new() };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    let _ = f.seek(SeekFrom::Start(len.saturating_sub(4096)));
    let mut buf = Vec::new();
    let _ = f.read_to_end(&mut buf);
    String::from_utf8_lossy(&buf)
        .lines()
        .map(|l| match l.find("] ") {
            Some(i) if l.starts_with('[') => l[i + 2..].trim().to_string(),
            _ => l.trim().to_string(),
        })
        .filter(|l| !l.is_empty())
        .collect()
}

/// 연결 창 로그 → (상태, 설명). 상태: connecting | connected | waiting | retrying
/// 연결 창은 언어 설정과 상관없이 로그의 이 줄들을 한국어로 쓴다 (client/src/app.rs, net.rs). 화면이 설명을 번역한다.
fn viewer_state(lines: &[String]) -> (&'static str, String) {
    for l in lines.iter().rev() {
        if l.starts_with("원격 화면") {
            return ("connected", l.clone());
        }
        if let Some(t) = l.strip_prefix("호스트: ") {
            return ("waiting", t.to_string());
        }
        if l.starts_with("연결됨") {
            return ("connected", String::new());
        }
        if l.starts_with("연결 끊김") || l.starts_with("연결 실패") {
            return ("retrying", l.clone());
        }
    }
    ("connecting", String::new())
}

// ── 상태 전달 ─────────────────────────────────────

fn snapshot(paths: &Paths, client: &Client, ts: &Value) -> String {
    let (host, running) = host_status(paths);
    let (key, port) = read_conf(&paths.conf());
    json!({
        "now": now_ms(),
        "os": sys::OS,
        "hostSupported": sys::HOST_SUPPORTED,
        "running": running,
        "flagOff": paths.flag().exists(),
        "hostInstalled": paths.host_exe().exists(),
        "host": host,
        "key": key,
        "port": port,
        "tailscale": ts,
        "computerName": sys::computer_name(),
        "panelVersion": env!("CARGO_PKG_VERSION"),
        "client": client.snapshot(),
        // 호스트/클라이언트 동시 사용 방지 (common::presence)
        "hostLive": miles_common::presence::host_live(&paths.state_dir),
        "clientBusy": miles_common::presence::client_active(&paths.state_dir),
    })
    .to_string()
}

/// 대시보드 창이 최소화되어 있으면 true: 상태 갱신을 늦춰 CPU 를 아낀다
static MINIMIZED: AtomicBool = AtomicBool::new(false);

/// Tailscale 상태를 4초마다 (최소화 중에는 12초마다) 따로 확인한다.
/// 명령이 늦거나 멈춰도 화면 갱신은 계속되도록 섞지 않는다. 돌려주는 것: (결과, 바로 확인하라는 요청)
fn spawn_tailscale_watcher() -> (mpsc::Receiver<Value>, mpsc::Sender<()>) {
    let (out, results) = mpsc::channel();
    let (refresh, requests) = mpsc::channel::<()>();
    std::thread::spawn(move || loop {
        if out.send(tailscale()).is_err() {
            return;
        }
        let wait = Duration::from_secs(if MINIMIZED.load(Ordering::Relaxed) { 12 } else { 4 });
        match requests.recv_timeout(wait) {
            Ok(()) => while requests.try_recv().is_ok() {}, // 몰린 요청은 한 번만 처리
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        }
    });
    (results, refresh)
}

fn spawn_poller(client: Arc<Client>, proxy: EventLoopProxy<UserEvent>, wake: mpsc::Receiver<()>) {
    std::thread::spawn(move || {
        let paths = Paths::new();
        let (results, refresh) = spawn_tailscale_watcher();
        // 처음에는 결과를 잠깐 기다린다 (화면이 '확인 불가' 로 시작하지 않도록)
        let mut ts = results
            .recv_timeout(Duration::from_millis(1500))
            .unwrap_or_else(|_| json!({ "state": "Unknown", "devices": [] }));
        loop {
            while let Ok(v) = results.try_recv() {
                ts = v;
            }
            if proxy.send_event(UserEvent::State(snapshot(&paths, &client, &ts))).is_err() {
                return;
            }
            // 최소화 중에는 3초마다만 (창을 다시 열면 바로 갱신)
            let wait = Duration::from_millis(if MINIMIZED.load(Ordering::Relaxed) { 3000 } else { 1000 });
            match wake.recv_timeout(wait) {
                Ok(()) => drop(refresh.send(())), // 화면 요청: 기기 목록도 바로 확인
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
            }
        }
    });
}

/// 화면(WebView)이 멈췄는지 감시한다. WebView2 는 드물게(주로 처음 실행할 때) 멈추거나 비정상 종료된다.
/// 시간이 아니라 답이 없는 갱신을 센다: 절전에서 깨어났거나, 관리자 권한 창 때문에 대시보드가
/// 기다리고 있던 시간은 화면 탓이 아니다.
#[derive(Default)]
struct Watchdog {
    /// 답을 받지 못한 갱신 수
    unanswered: u32,
    /// 지금 화면이 답한 횟수
    answers: u32,
    /// 잇달아 다시 만든 횟수
    rebuilds: u32,
    last: Option<Instant>,
}

impl Watchdog {
    /// 화면이 답함
    fn answered(&mut self) {
        self.unanswered = 0;
        self.answers += 1;
        if self.answers >= 30 {
            self.rebuilds = 0; // 한동안 잘 움직였으면 다음에 멈췄을 때 처음부터 다시 시도한다
        }
    }

    /// 화면에 갱신을 보냄. 화면을 다시 만들어야 하면 true
    fn sent(&mut self, now: Instant, minimized: bool) -> bool {
        if minimized {
            self.unanswered = 0;
            return false;
        }
        if self.last.is_some_and(|t| now.duration_since(t) < Duration::from_millis(500)) {
            return false; // 밀려 있다가 한꺼번에 온 갱신은 한 번으로 센다
        }
        self.last = Some(now);
        self.unanswered += 1;
        if self.unanswered <= 8 || self.rebuilds >= 5 {
            return false;
        }
        self.unanswered = 0;
        self.answers = 0;
        self.rebuilds += 1;
        true
    }
}

// ── 창 ──────────────────────────────────────────

/// 화면(WebView) 만들기. 화면은 1초마다 오는 상태 갱신에 응답(beat)한다.
/// 화면에 결과를 알려야 할 때(연결 실패 등)는 `notice` 에 넣어 두면 다음 갱신 때 전달된다.
fn build_webview(
    window: &Rc<Window>,
    ctx: &mut WebContext,
    client: Arc<Client>,
    wake_tx: mpsc::Sender<()>,
    watchdog: Rc<RefCell<Watchdog>>,
    notice: Rc<RefCell<Vec<Value>>>,
) -> wry::Result<WebView> {
    let paths = Paths::new();
    let win = window.clone();
    let ipc_handler = move |req: wry::http::Request<String>| {
        watchdog.borrow_mut().answered();
        let Ok(msg) = serde_json::from_str::<Value>(req.body()) else { return };
        let s = |k: &str| msg[k].as_str().unwrap_or("").to_string();
        match msg["cmd"].as_str().unwrap_or("") {
            "ready" => {
                let _ = wake_tx.send(());
            }
            "power" => {
                set_power(&paths, msg["on"].as_bool().unwrap_or(false));
                let _ = wake_tx.send(());
            }
            "copy" => sys::copy_text(&win, &s("text")),
            "theme" => {
                let light = msg["light"].as_bool().unwrap_or(false);
                save_light(&paths, light);
                apply_window_theme(&win, light);
            }
            "lang" => save_lang(&paths, &s("lang")),
            "openLog" => sys::open_text_file(&paths.log()),
            "openFolder" => sys::open_folder(&paths.host_dir),
            "connect" => {
                let r = client.connect(&s("host"), &s("name"), &s("key"), msg["remember"].as_bool().unwrap_or(true));
                if let Err(e) = r {
                    notice.borrow_mut().push(e);
                }
                let _ = wake_tx.send(());
            }
            "close" => {
                client.close(msg["id"].as_u64().unwrap_or(0) as u32);
                let _ = wake_tx.send(());
            }
            "forget" => {
                client.forget(&s("host"));
                let _ = wake_tx.send(());
            }
            _ => {}
        }
    };
    // 저장된 테마와 언어를 처음부터 적용 (불러온 뒤 바뀌며 깜빡이지 않도록)
    let light = load_light(&Paths::new());
    let lang = load_lang(&Paths::new());
    let html = UI.replacen(
        "<html lang=\"ko\">",
        &format!("<html lang=\"{lang}\"{}>", if light { " data-theme=\"light\"" } else { "" }),
        1,
    );
    let bg = if light { BASE_LIGHT } else { BASE };
    let b = WebViewBuilder::new_with_web_context(ctx)
        .with_html(html)
        .with_background_color((bg.0, bg.1, bg.2, 255))
        .with_new_window_req_handler(|_, _| wry::NewWindowResponse::Deny)
        .with_ipc_handler(ipc_handler);
    sys::webview_builder(b).build(window.as_ref())
}

fn main() {
    // 시험 모드(MILES_STATE_DIR): 설치된 대시보드와 따로 실행 (한 창 규칙 건너뜀, 제목 구분)
    let test_mode = std::env::var_os("MILES_STATE_DIR").is_some();
    if !test_mode && sys::focus_existing() {
        return;
    }
    let paths = Paths::new();
    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();

    let builder = WindowBuilder::new()
        .with_title(if test_mode { format!("{TITLE} (시험)") } else { TITLE.to_string() })
        .with_inner_size(LogicalSize::new(1100.0, 740.0))
        .with_min_inner_size(LogicalSize::new(960.0, 660.0))
        .with_visible(false);
    let window = Rc::new(sys::window_builder(builder).build(&event_loop).expect("창을 만들 수 없습니다"));
    apply_window_theme(&window, load_light(&paths));
    if let Some(m) = window.current_monitor() {
        let (ms, mp, ws) = (m.size(), m.position(), window.outer_size());
        window.set_outer_position(PhysicalPosition::new(
            mp.x + (ms.width as i32 - ws.width as i32) / 2,
            mp.y + (ms.height as i32 - ws.height as i32) / 2,
        ));
    }

    let client = Arc::new(Client {
        paths: Paths::new(),
        viewers: Mutex::new(Vec::new()),
        events: Mutex::new(VecDeque::new()),
        next_id: AtomicU32::new(1),
    });
    let (wake_tx, wake_rx) = mpsc::channel::<()>();
    let watchdog = Rc::new(RefCell::new(Watchdog::default()));
    let notice = Rc::new(RefCell::new(Vec::<Value>::new()));

    // WebView 데이터 폴더: 설치 폴더는 쓰기 불가라 사용자 폴더에
    let mut ctx = WebContext::new(Some(paths.state_dir.join("webview")));
    let build = {
        let (window, client, watchdog, notice) = (window.clone(), client.clone(), watchdog.clone(), notice.clone());
        let wake_tx = wake_tx.clone();
        move |ctx: &mut WebContext| {
            build_webview(&window, ctx, client.clone(), wake_tx.clone(), watchdog.clone(), notice.clone())
        }
    };
    let mut webview = Some(build(&mut ctx).expect("화면(WebView)을 시작할 수 없습니다"));
    window.set_visible(true);
    window.set_focus();

    spawn_poller(client.clone(), event_loop.create_proxy(), wake_rx);

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        match event {
            Event::UserEvent(UserEvent::State(s)) => {
                let minimized = window.is_minimized();
                MINIMIZED.store(minimized, Ordering::Relaxed);
                if let Some(w) = &webview {
                    let _ = w.evaluate_script(&format!("window.rdUpdate && window.rdUpdate({s})"));
                    for n in notice.borrow_mut().drain(..) {
                        let _ = w.evaluate_script(&format!("window.rdNotice && window.rdNotice({n})"));
                    }
                }
                let stalled = watchdog.borrow_mut().sent(Instant::now(), minimized);
                if stalled {
                    webview = None;
                    webview = build(&mut ctx).ok();
                }
            }
            Event::WindowEvent { event: WindowEvent::Focused(true), .. } => {
                // 최소화에서 돌아오면 바로 최신 상태로
                if MINIMIZED.swap(false, Ordering::Relaxed) {
                    let _ = wake_tx.send(());
                }
            }
            Event::WindowEvent { event: WindowEvent::CloseRequested, .. } => {
                // 열어 둔 연결 창은 그대로 둔다 (대시보드를 닫아도 원격 작업은 계속)
                *control_flow = ControlFlow::Exit;
            }
            _ => {}
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ui_lang_file() {
        let dir = std::env::temp_dir().join(format!("miles-panel-lang-{}", std::process::id()));
        let paths = Paths { host_dir: dir.clone(), state_dir: dir.clone() };
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(load_lang(&paths), "ko"); // 파일이 없으면 한국어
        save_lang(&paths, "de");
        assert_eq!(load_lang(&paths), "de");
        save_lang(&paths, "xx"); // 모르는 코드는 저장하지 않는다
        assert_eq!(load_lang(&paths), "de");
        std::fs::write(dir.join("ui-lang"), " FR\n").unwrap();
        assert_eq!(load_lang(&paths), "fr");
        std::fs::write(dir.join("ui-lang"), "klingon").unwrap();
        assert_eq!(load_lang(&paths), "ko");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn test_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("miles-panel-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn reads_the_host_settings_like_the_host() {
        let dir = test_dir("conf");
        let p = dir.join("host.conf");
        assert_eq!(read_conf(&p), (String::new(), miles_common::DEFAULT_PORT)); // 파일이 없음
        std::fs::write(&p, "# key = \"OLD\"\nlisten = \"0.0.0.0:5000\"\nkey = \"AB-12\"  # 내 키\n").unwrap();
        assert_eq!(read_conf(&p), ("AB-12".into(), 5000));
        // 메모장에서 '유니코드(UTF-16)' 로 저장한 설정
        let utf16: Vec<u8> =
            [0xFEFF].into_iter().chain("key = \"AB-12\"\r\n".encode_utf16()).flat_map(u16::to_le_bytes).collect();
        std::fs::write(&p, utf16).unwrap();
        assert_eq!(read_conf(&p), ("AB-12".into(), miles_common::DEFAULT_PORT));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn saved_devices_are_replaced_at_once() {
        let dir = test_dir("devices");
        let paths = Paths { host_dir: dir.clone(), state_dir: dir.clone() };
        let one = |h: &str| Saved { host: h.into(), name: "기기".into(), key: "K".into() };
        store_saved(&paths, &[one("10.0.0.1")]);
        store_saved(&paths, &[one("10.0.0.1"), one("10.0.0.2")]);
        let hosts: Vec<String> = load_saved(&paths).into_iter().map(|s| s.host).collect();
        assert_eq!(hosts, ["10.0.0.1", "10.0.0.2"]);
        // 임시 파일(접속 키가 들어 있음)이 남지 않는다
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_window_from_before_does_not_write_into_the_new_log() {
        let dir = test_dir("log");
        let p = dir.join("viewers").join("viewer-1.log");
        let mut before = new_log(&p).unwrap(); // 대시보드를 닫아도 열려 있는 연결 창
        let mut now = new_log(&p).unwrap();
        writeln!(before, "[  1.000] 원격 화면 1920x1080 (모니터 1/1)").unwrap();
        writeln!(now, "[  0.100] 호스트: 대기").unwrap();
        writeln!(before, "[  2.000] 연결 끊김").unwrap();
        assert_eq!(tail_lines(&p), ["호스트: 대기"]);
        drop((before, now));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn watchdog_counts_updates_without_an_answer() {
        let t = Instant::now();
        let at = |ms: u64| t + Duration::from_millis(ms);
        let mut w = Watchdog::default();
        // 절전에서 깨어남: 시간이 많이 지났어도 화면이 답하면 그대로 둔다
        assert!(!w.sent(at(0), false));
        assert!(!w.sent(at(3_600_000), false));
        w.answered();
        // 대시보드가 멈춰 있는 동안 밀린 갱신 30개가 한꺼번에 옴
        let t0 = 3_700_000;
        assert!((0..30).all(|i| !w.sent(at(t0 + i), false)));
        w.answered();
        // 최소화 중에는 보지 않는다
        assert!((0..30).all(|i| !w.sent(at(t0 + 10_000 + i * 1000), true)));
        // 정말 멈춤: 1초마다 보낸 갱신 8번에 답이 없으면 9번째에 다시 만든다. 잇달아 다섯 번까지만
        let t0 = 4_000_000;
        let rebuilt: Vec<u64> = (0..100).filter(|i| w.sent(at(t0 + i * 1000), false)).collect();
        assert_eq!(rebuilt, [8, 17, 26, 35, 44]);
        // 한동안 잘 움직인 뒤에는 다시 만들 수 있다
        (0..30).for_each(|_| w.answered());
        let t0 = 5_000_000;
        assert_eq!((0..100).filter(|i| w.sent(at(t0 + i * 1000), false)).count(), 5);
    }

    #[test]
    fn ui_has_all_languages() {
        // 화면(ui.html)의 언어 목록과 같은지, 그리고 대시보드가 바꾸는 <html lang="ko"> 가 그대로 있는지
        assert!(UI.contains("<html lang=\"ko\">"));
        for l in LANGS {
            assert!(UI.contains(&format!("['{l}', ")), "ui.html LANGS 에 {l} 없음");
        }
    }
}
