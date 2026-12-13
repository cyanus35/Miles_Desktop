//! 인코딩 설정 (OS 공통). 실제 인코더는 OS 별로 다르다:
//! - Windows: OpenH264 (oh264.rs)
//! - macOS: VideoToolbox (platform/macos)

// threads / complexity / screen 은 OpenH264(Windows) 전용
#[cfg_attr(target_os = "macos", allow(dead_code))]
#[derive(Clone, Copy, Debug)]
pub struct EncodeSettings {
    pub bitrate_kbps: u32,
    pub fps: u32,
    pub qp_min: u8,
    pub qp_max: u8,
    pub rc: RcMode,
    /// 병렬 인코딩 슬라이스/스레드 수 (1 = 단일)
    pub threads: u16,
    /// 0=low, 1=medium, 2=high
    pub complexity: u8,
    /// true: 화면 콘텐츠 모드, false: 카메라(일반 영상) 모드
    pub screen: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RcMode {
    Quality,
    Bitrate,
    Buffer,
}

impl RcMode {
    pub fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "quality" => Some(RcMode::Quality),
            "bitrate" => Some(RcMode::Bitrate),
            "buffer" => Some(RcMode::Buffer),
            _ => None,
        }
    }
}

impl Default for EncodeSettings {
    fn default() -> Self {
        EncodeSettings {
            bitrate_kbps: 20_000,
            fps: 60,
            qp_min: 12,
            qp_max: 36,
            rc: RcMode::Bitrate,
            threads: 4,
            complexity: 0,
            screen: false,
        }
    }
}

#[derive(Debug)]
pub struct EncodeError(pub String);

impl std::fmt::Display for EncodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "인코더: {}", self.0)
    }
}

pub use crate::platform::H264;
