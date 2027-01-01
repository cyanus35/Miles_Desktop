//! OS 별 구현. 각 OS 모듈은 같은 이름으로 다음을 제공한다:
//! - `capture`: `Monitor`, `Capturer`, `enumerate_monitors`, `virtual_desktop`
//! - `display`: `System` (모니터 해상도 읽기와 바꾸기)
//! - `virtual_monitor`: `Virtual` (모니터가 없을 때 꽂는 가상 모니터)
//! - `audio`: `AudioCapture` (컴퓨터에서 나는 소리, 48kHz 스테레오)
//! - `input`: `Injector` (윈도우 스캔코드 기준 키 입력, 마우스, 휠)
//! - `clipboard`: `run` (텍스트 클립보드 동기화 스레드)
//! - `sys`: 프로세스 설정, 절전 방지, 중복 실행 확인, 컴퓨터 이름
//! - `H264`: 하드웨어/소프트웨어 H.264 인코더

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
