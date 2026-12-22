//! 한 기기가 '공유(호스트) 중' 과 '다른 기기에 연결(클라이언트) 중' 을 동시에 하지 않도록 서로 알리는 표시 파일.
//!
//! 두 기기가 서로를 동시에 원격 제어하면 화면 안에 화면이 끝없이 겹친다. 그래서
//! - 이 기기가 원격 제어되는 중(호스트 세션 진행 중)이면 다른 기기에 연결할 수 없고,
//! - 이 기기에서 연결 창이 열려 있으면 들어오는 원격 제어는 그 창이 닫힐 때까지 기다린다.
//!
//! 상태 폴더(Windows: %LOCALAPPDATA%\Miles_Desktop, macOS: ~/Library/Application Support/Miles_Desktop)에
//! - `host-live` : 호스트 세션이 진행 중인 동안 1초마다 갱신
//! - `clients/<pid>` : 연결 창(Miles_Desktop_Client)이 실행 중인 동안 1초마다 갱신
//!
//! 을 둔다. 프로그램이 비정상 종료해도 3초가 지나면 낡은 표시로 보고 무시한다.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

/// 이보다 오래 갱신되지 않은 표시 파일은 무시
const FRESH: Duration = Duration::from_secs(3);

/// 사용자 상태 폴더의 기본 위치 (환경 변수 MILES_STATE_DIR 가 있으면 그곳)
pub fn default_state_dir() -> PathBuf {
    if let Some(p) = std::env::var_os("MILES_STATE_DIR") {
        return PathBuf::from(p);
    }
    #[cfg(windows)]
    {
        local_appdata()
            .or_else(|| std::env::var_os("LOCALAPPDATA").map(PathBuf::from))
            .unwrap_or_else(std::env::temp_dir)
            .join("Miles_Desktop")
    }
    #[cfg(not(windows))]
    {
        std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir)
            .join("Library")
            .join("Application Support")
            .join("Miles_Desktop")
    }
}

/// 작업 스케줄러로 실행되면 LOCALAPPDATA 환경 변수가 없을 수 있으므로 Windows 에 직접 묻는다.
#[cfg(windows)]
fn local_appdata() -> Option<PathBuf> {
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::{FOLDERID_LocalAppData, SHGetKnownFolderPath, KF_FLAG_DEFAULT};
    unsafe {
        let p = SHGetKnownFolderPath(&FOLDERID_LocalAppData, KF_FLAG_DEFAULT, None).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        s.map(PathBuf::from)
    }
}

fn fresh(p: &Path) -> bool {
    std::fs::metadata(p).and_then(|m| m.modified()).is_ok_and(|t| is_fresh(t, SystemTime::now()))
}

/// 표시 파일의 시각이 지금과 가까운지. 시계가 뒤로 맞춰지면 낡은 파일이 미래 시각으로 보일 수 있으므로 양쪽 다 본다
fn is_fresh(t: SystemTime, now: SystemTime) -> bool {
    now.duration_since(t).unwrap_or_else(|e| e.duration()) < FRESH
}

fn touch(p: &Path) {
    let _ = std::fs::write(p, std::process::id().to_string());
}

// ── 호스트 쪽 ──────────────────────────────────────

fn host_live_path(dir: &Path) -> PathBuf {
    dir.join("host-live")
}

/// 호스트 세션이 진행 중임을 표시 (진행 중에는 1초마다 다시 부른다)
pub fn mark_host_live(dir: &Path) {
    touch(&host_live_path(dir));
}

/// 호스트 세션 끝
pub fn clear_host_live(dir: &Path) {
    let _ = std::fs::remove_file(host_live_path(dir));
}

/// 이 기기가 지금 다른 기기에서 원격 제어되고 있는지
pub fn host_live(dir: &Path) -> bool {
    fresh(&host_live_path(dir))
}

// ── 클라이언트 쪽 ───────────────────────────────────

fn clients_dir(dir: &Path) -> PathBuf {
    dir.join("clients")
}

/// 이 기기에서 연결 창이 열려 있는지 (낡은 표시 파일은 지운다)
pub fn client_active(dir: &Path) -> bool {
    let Ok(rd) = std::fs::read_dir(clients_dir(dir)) else { return false };
    let mut any = false;
    for e in rd.flatten() {
        let p = e.path();
        if fresh(&p) {
            any = true;
        } else {
            let _ = std::fs::remove_file(&p);
        }
    }
    any
}

/// 연결 창이 살아 있는 동안 표시 파일을 1초마다 갱신한다. 없어질 때 파일을 지운다.
pub struct ClientBeacon {
    path: PathBuf,
    stop: Arc<AtomicBool>,
}

impl ClientBeacon {
    pub fn start(dir: &Path) -> ClientBeacon {
        let cdir = clients_dir(dir);
        let _ = std::fs::create_dir_all(&cdir);
        let path = cdir.join(std::process::id().to_string());
        touch(&path);
        let stop = Arc::new(AtomicBool::new(false));
        let (p, s) = (path.clone(), stop.clone());
        let _ = std::thread::Builder::new().name("presence".into()).spawn(move || {
            while !s.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_secs(1));
                if !s.load(Ordering::Relaxed) {
                    touch(&p);
                }
            }
        });
        ClientBeacon { path, stop }
    }
}

impl Drop for ClientBeacon {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = std::fs::remove_file(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_and_future_marks_are_ignored() {
        let now = SystemTime::now();
        assert!(is_fresh(now, now));
        assert!(is_fresh(now - Duration::from_secs(1), now));
        assert!(is_fresh(now + Duration::from_secs(1), now)); // 파일 시스템 시각이 조금 앞설 수 있다
        assert!(!is_fresh(now - Duration::from_secs(10), now));
        assert!(!is_fresh(now + Duration::from_secs(3600), now)); // 시계가 한 시간 뒤로 맞춰짐
    }

    #[test]
    fn host_and_client_marks() {
        let dir = std::env::temp_dir().join(format!("miles-presence-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        assert!(!host_live(&dir));
        mark_host_live(&dir);
        assert!(host_live(&dir));
        clear_host_live(&dir);
        assert!(!host_live(&dir));

        assert!(!client_active(&dir));
        let b = ClientBeacon::start(&dir);
        assert!(client_active(&dir));
        drop(b);
        assert!(!client_active(&dir));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
