//! Tailscale 상태 읽기: `tailscale status --json` 을 실행해 이 기기와 다른 기기의 주소·이름·연결 상태를 얻는다.

use std::net::IpAddr;
use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

use serde_json::{json, Value};

use crate::proc::output_within;

#[cfg(windows)]
fn candidates() -> Vec<PathBuf> {
    let pf = std::env::var_os("ProgramFiles").map(PathBuf::from).unwrap_or_else(|| "C:\\Program Files".into());
    vec![pf.join("Tailscale").join("tailscale.exe")]
}

#[cfg(not(windows))]
fn candidates() -> Vec<PathBuf> {
    let paths =
        ["/Applications/Tailscale.app/Contents/MacOS/Tailscale", "/usr/local/bin/tailscale", "/opt/homebrew/bin/tailscale"];
    paths.iter().map(PathBuf::from).collect()
}

/// `tailscale` 명령 (설치되어 있지 않으면 None). 윈도우에서는 콘솔 창이 뜨지 않게 실행한다.
fn command() -> Option<Command> {
    let exe = candidates().into_iter().find(|p| p.exists())?;
    #[allow(unused_mut)]
    let mut c = Command::new(exe);
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut c, 0x0800_0000); // CREATE_NO_WINDOW
    Some(c)
}

/// 지금 상태: `{ state, selfIp, selfName, devices: [{ name, ip, os, online, direct, relay, lastSeen }] }`
///
/// state: Tailscale 이 알려 주는 상태(Running, Stopped, NeedsLogin, Starting 등) | Missing | Unknown
pub fn status() -> Value {
    status_within(Duration::from_secs(10))
}

fn status_within(limit: Duration) -> Value {
    let Some(mut cmd) = command() else {
        return json!({ "state": "Missing", "devices": [] });
    };
    match output_within(cmd.args(["status", "--json"]), limit) {
        Some(out) => parse(&out),
        None => json!({ "state": "Unknown", "devices": [] }),
    }
}

/// 주소 → Tailscale 기기 이름 (관리 페이지에 보이는 이름). 모르거나 3초 안에 알 수 없으면 None
pub fn device_name(ip: IpAddr) -> Option<String> {
    let ip = ip.to_string();
    let st = status_within(Duration::from_secs(3));
    let d = st["devices"].as_array()?.iter().find(|d| d["ip"].as_str() == Some(&ip))?;
    d["name"].as_str().filter(|n| !n.is_empty()).map(String::from)
}

fn parse(stdout: &[u8]) -> Value {
    // tailscale 출력은 UTF-8 (기기 이름에 한글이 있을 수 있음)
    let Ok(j) = serde_json::from_slice::<Value>(stdout) else {
        return json!({ "state": "Stopped", "devices": [] });
    };
    let text = |v: &Value| v.as_str().unwrap_or("").to_string();
    let ipv4 = |n: &Value| {
        let all = n["TailscaleIPs"].as_array().into_iter().flatten();
        all.filter_map(Value::as_str).find(|s| !s.contains(':')).unwrap_or("").to_string()
    };
    // 관리 페이지에 보이는 기기 이름 = DNS 이름의 첫 부분
    let name = |n: &Value| {
        let first = n["DNSName"].as_str().unwrap_or("").split('.').next().unwrap_or("");
        if first.is_empty() { text(&n["HostName"]) } else { first.to_string() } // 비어 있으면 화면이 "기기" 로 보여 준다
    };
    let peers = j["Peer"].as_object().into_iter().flat_map(|m| m.values());
    let devices: Vec<Value> = peers
        .filter(|n| !ipv4(n).is_empty())
        .map(|n| {
            json!({
                "name": name(n),
                "ip": ipv4(n),
                "os": text(&n["OS"]),
                "online": n["Online"].as_bool().unwrap_or(false),
                "direct": !text(&n["CurAddr"]).is_empty(),
                "relay": text(&n["Relay"]),
                "lastSeen": text(&n["LastSeen"]),
            })
        })
        .collect();
    json!({
        "state": j["BackendState"].as_str().unwrap_or("Unknown"),
        "selfIp": ipv4(&j["Self"]),
        "selfName": name(&j["Self"]),
        "devices": devices,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_devices() {
        let out = json!({
            "BackendState": "Running",
            "Self": { "DNSName": "my-pc.example.ts.net.", "HostName": "MY-PC", "TailscaleIPs": ["fd7a::1", "100.64.0.1"] },
            "Peer": {
                "a": { "DNSName": "laptop.example.ts.net.", "TailscaleIPs": ["100.64.0.2", "fd7a::2"], "OS": "macOS",
                       "Online": true, "CurAddr": "192.0.2.7:41641", "Relay": "tok", "LastSeen": "2026-01-01T00:00:00Z" },
                "b": { "DNSName": "", "HostName": "내 태블릿", "TailscaleIPs": ["100.64.0.3"] },
                "c": { "DNSName": "no-address.example.ts.net.", "TailscaleIPs": null },
            },
        });
        let s = parse(out.to_string().as_bytes());
        assert_eq!((&s["state"], &s["selfIp"], &s["selfName"]), (&json!("Running"), &json!("100.64.0.1"), &json!("my-pc")));
        assert_eq!(
            s["devices"],
            json!([
                { "name": "laptop", "ip": "100.64.0.2", "os": "macOS", "online": true, "direct": true, "relay": "tok",
                  "lastSeen": "2026-01-01T00:00:00Z" },
                { "name": "내 태블릿", "ip": "100.64.0.3", "os": "", "online": false, "direct": false, "relay": "", "lastSeen": "" },
            ])
        );
    }

    #[test]
    fn not_running() {
        assert_eq!(parse(b"failed to connect to local tailscaled")["state"], "Stopped");
        assert_eq!(parse(br#"{"BackendState":"NeedsLogin","Peer":null}"#)["state"], "NeedsLogin");
    }
}
