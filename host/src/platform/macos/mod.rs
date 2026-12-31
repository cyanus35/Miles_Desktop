//! macOS 구현 (Intel, Apple 실리콘 공통):
//! ScreenCaptureKit 화면·소리 캡처, CGEvent 입력, NSPasteboard 클립보드, VideoToolbox H.264 인코더.
//!
//! 필요한 권한: 화면 기록(화면 및 시스템 오디오 녹음), 손쉬운 사용.
//! 최소 macOS 12.3 (ScreenCaptureKit). 그보다 오래된 macOS 에서는 실행은 되지만 캡처가 시작되지 않는다.

pub mod audio;
pub mod capture;
pub mod clipboard;
pub mod display;
mod encoder;
mod ffi;
pub mod input;
pub mod sys;
pub mod virtual_monitor;

pub use encoder::H264;
