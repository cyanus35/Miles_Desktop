//! Miles Desktop 공통 모듈.
//!
//! - [`proto`]: 호스트 ↔ 클라이언트 메시지 정의와 바이너리 인코딩
//! - [`secure`]: Noise(NNpsk0) 기반 인증 + 암호화 TCP 채널
//! - [`audio`]: 소리 압축/해제 (Opus)
//! - [`config`]: `key = value` 형식의 간단한 설정 파서
//! - [`presence`]: 호스트/클라이언트를 동시에 하지 않도록 서로 알리는 표시 파일

pub mod audio;
pub mod config;
pub mod presence;
pub mod proto;
pub mod secure;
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

/// 경과 시간이 붙은 간단한 로그 (외부 크레이트 없이).
#[macro_export]
macro_rules! log {
    ($($arg:tt)*) => {{
        eprintln!("[{:>9.3}] {}", $crate::uptime_secs(), format!($($arg)*));
    }};
}
