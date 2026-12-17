//! OS 별 구현. 각 OS 모듈은 같은 이름으로 다음을 제공한다:
//! - `capture`: `Monitor`, `Capturer`, `enumerate_monitors`, `virtual_desktop`
//! - `audio`: `AudioCapture` (컴퓨터에서 나는 소리, 48kHz 스테레오)
//! - `input`: `Injector` (윈도우 스캔코드 기준 키 입력, 마우스, 휠)
//! - `clipboard`: `run` (텍스트 클립보드 동기화 스레드)
//! - `sys`: 프로세스 설정, 절전 방지, 상태 폴더, 중복 실행 확인, 컴퓨터 이름, tailscale 명령
//! - `H264`: 하드웨어/소프트웨어 H.264 인코더

use std::path::{Path, PathBuf};

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use self::windows::*;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use self::macos::*;

#[cfg(not(any(windows, target_os = "macos")))]
compile_error!("Miles_Desktop_Host 는 Windows 와 macOS 만 지원합니다.");

/// 실행 파일이 있는 폴더
#[cfg_attr(target_os = "macos", allow(dead_code))]
pub fn exe_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from("."))
}
