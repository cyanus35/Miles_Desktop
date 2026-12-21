//! Windows 클립보드 텍스트 읽기/쓰기 (호스트·클라이언트·대시보드 공용).

use std::time::Duration;

use crate::clip::{Clip, Clipboard};
use crate::proto::{to_unix_newlines, to_windows_newlines};

pub use windows::Win32::Foundation::HWND;
use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber, IsClipboardFormatAvailable,
    OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::System::Ole::CF_UNICODETEXT;

/// 이 컴퓨터의 클립보드. 창은 이 프로세스의 것이어야 한다 (NULL 이면 SetClipboardData 가 실패한다)
pub struct WinClipboard(pub HWND);

impl WinClipboard {
    /// 다른 프로그램이 쓰는 중이면 잠깐만 기다려 본다 (그래도 안 되면 부르는 쪽이 나중에 다시 한다)
    fn open(&self) -> Option<Opened> {
        for i in 0..6 {
            if i > 0 {
                std::thread::sleep(Duration::from_millis(10));
            }
            if unsafe { OpenClipboard(Some(self.0)) }.is_ok() {
                return Some(Opened);
            }
        }
        None
    }
}

/// 열린 동안 살아 있고, 사라질 때 닫는다
struct Opened;

impl Drop for Opened {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseClipboard();
        }
    }
}

/// 유니코드 글을 담은 시스템 메모리
fn global_text(text: &str) -> Option<HGLOBAL> {
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let hg = GlobalAlloc(GMEM_MOVEABLE, wide.len() * 2).ok()?;
        let p = GlobalLock(hg) as *mut u16;
        if p.is_null() {
            let _ = GlobalFree(Some(hg));
            return None;
        }
        std::ptr::copy_nonoverlapping(wide.as_ptr(), p, wide.len());
        let _ = GlobalUnlock(hg);
        Some(hg)
    }
}

impl Clipboard for WinClipboard {
    fn seq(&mut self) -> i64 {
        unsafe { GetClipboardSequenceNumber() as i64 }
    }

    fn read(&mut self) -> Clip {
        let Some(_open) = self.open() else { return Clip::Busy };
        unsafe {
            if IsClipboardFormatAvailable(CF_UNICODETEXT.0 as u32).is_err() {
                return Clip::Other;
            }
            let Ok(h) = GetClipboardData(CF_UNICODETEXT.0 as u32) else { return Clip::Other };
            let hg = HGLOBAL(h.0);
            let p = GlobalLock(hg) as *const u16;
            if p.is_null() {
                return Clip::Other;
            }
            let units = GlobalSize(hg) / 2;
            let slice = std::slice::from_raw_parts(p, units);
            let len = slice.iter().position(|&c| c == 0).unwrap_or(units);
            let s = String::from_utf16_lossy(&slice[..len]);
            let _ = GlobalUnlock(hg);
            Clip::Text(to_unix_newlines(&s))
        }
    }

    fn write(&mut self, text: &str) -> bool {
        // 메모리를 먼저 준비한다: 실패해도 원래 있던 내용은 남는다
        let Some(hg) = global_text(&to_windows_newlines(text)) else { return false };
        let done = self.open().is_some_and(|_open| unsafe {
            EmptyClipboard().is_ok() && SetClipboardData(CF_UNICODETEXT.0 as u32, Some(HANDLE(hg.0))).is_ok()
        });
        if !done {
            // 성공했을 때만 메모리 소유권이 시스템으로 넘어간다
            unsafe {
                let _ = GlobalFree(Some(hg));
            }
        }
        done
    }
}
