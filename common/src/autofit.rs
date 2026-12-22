//! '최적 해상도 자동 선택' 설정 (대시보드의 설정에서 켜고 끈다).
//!
//! 기본은 사용이고, 끄면 상태 폴더에 `auto-resolution-off` 파일이 생긴다.
//! 호스트와 클라이언트가 같은 설정을 보며(어느 한쪽이라도 끄면 해상도를 바꾸지 않는다),
//! 파일이 있는지만 확인하므로 연결 중에 바꿔도 곧바로 적용된다.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};

fn off_flag(state_dir: &Path) -> PathBuf {
    state_dir.join("auto-resolution-off")
}

pub fn enabled(state_dir: &Path) -> bool {
    !off_flag(state_dir).exists()
}

pub fn set(state_dir: &Path, on: bool) -> std::io::Result<()> {
    let flag = off_flag(state_dir);
    if on {
        match std::fs::remove_file(flag) {
            Err(e) if e.kind() != ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    } else {
        std::fs::create_dir_all(state_dir)?;
        std::fs::write(flag, "off\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn on_unless_turned_off() {
        let dir = std::env::temp_dir().join(format!("miles-autofit-{}", std::process::id()));
        assert!(enabled(&dir)); // 폴더가 없어도 기본은 사용
        set(&dir, true).unwrap();
        assert!(enabled(&dir));
        set(&dir, false).unwrap();
        set(&dir, false).unwrap();
        assert!(!enabled(&dir));
        set(&dir, true).unwrap();
        assert!(enabled(&dir));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
