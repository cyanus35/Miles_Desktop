//! Miles Desktop 공통 모듈.
//!
//! - [`proto`]: 호스트 ↔ 클라이언트 메시지 정의와 바이너리 인코딩
//! - [`secure`]: Noise(NNpsk0) 기반 인증 + 암호화 TCP 채널
//! - [`audio`]: 소리 압축/해제 (Opus)
//! - [`clip`]: 글 클립보드 동기화
//! - [`autofit`]: '최적 해상도 자동 선택' 설정
//! - [`config`]: `key = value` 형식의 간단한 설정 파서
//! - [`presence`]: 호스트/클라이언트를 동시에 하지 않도록 서로 알리는 표시 파일
//! - [`proc`]: 다른 프로그램을 시간 제한을 두고 실행
//! - [`tailscale`]: Tailscale 기기 목록과 연결 상태

pub mod audio;
pub mod autofit;
pub mod clip;
pub mod config;
pub mod presence;
pub mod proc;
pub mod proto;
pub mod secure;
pub mod tailscale;
#[cfg(windows)]
pub mod winclip;

/// 기본 TCP 포트.
pub const DEFAULT_PORT: u16 = 47800;

/// 프로토콜 버전. 호스트와 클라이언트가 다르면 연결을 거부한다.
pub const PROTOCOL_VERSION: u16 = 1;

/// 커서 모양 캐시 크기. 호스트는 모양이 이만큼 쌓이면 표를 비우고 새 id 로 다시 보낸다.
/// id 는 계속 늘어나므로 클라이언트는 가장 최근 이 개수만큼의 id 만 남겨 두면 된다.
pub const CURSOR_CACHE_LIMIT: u32 = 128;

/// 프로그램 시작 후 경과 시간(초). 로그용.
pub fn uptime_secs() -> f64 {
    use std::sync::OnceLock;
    use std::time::Instant;
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_secs_f64()
}

/// 지금 시각 (유닉스 ms)
pub fn now_ms() -> u64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// 한 번에 많은 픽셀을 계산하는 명령(AVX2)을 이 CPU 에서 쓸 수 있는지
pub fn has_avx2() -> bool {
    #[cfg(target_arch = "x86_64")]
    return is_x86_feature_detected!("avx2");
    #[cfg(not(target_arch = "x86_64"))]
    false
}

/// 호스트가 만들어 넣는 키보드·마우스 입력의 표식 (Windows dwExtraInfo).
/// 클라이언트는 이 표식이 있는 키를 원격으로 보내지 않는다 (화상 키보드나 키 바꾸기 프로그램이 넣은 키는 보낸다)
pub const INPUT_MARK: usize = 0x4D69_6C65;

/// 로그 한 줄 쓰기 ([`log!`] 이 부른다).
/// 한 줄을 한 번에 쓰고, 쓸 수 없어도(디스크가 가득 찼거나 콘솔이 닫힘) 프로그램은 계속 돌아야 하므로 실패는 무시한다.
pub fn log_line(text: std::fmt::Arguments) {
    use std::io::Write;
    let line = format!("[{:>9.3}] {text}\n", uptime_secs());
    let _ = std::io::stderr().lock().write_all(line.as_bytes());
}

/// 경과 시간이 붙은 간단한 로그 (외부 크레이트 없이).
#[macro_export]
macro_rules! log {
    ($($arg:tt)*) => {
        $crate::log_line(format_args!($($arg)*))
    };
}
