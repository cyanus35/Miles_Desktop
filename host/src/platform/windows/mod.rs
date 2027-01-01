//! Windows 구현: DXGI 화면 캡처, WASAPI 소리 캡처, SendInput 입력, Win32 클립보드, OpenH264 인코더.

pub mod audio;
pub mod capture;
pub mod clipboard;
pub mod display;
pub mod input;
mod keep_drawing;
mod pointer;
pub mod sys;
mod turn;
pub mod virtual_monitor;

pub use crate::oh264::H264;
