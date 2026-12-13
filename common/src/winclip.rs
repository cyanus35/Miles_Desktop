//! Windows 클립보드 텍스트 읽기/쓰기 (호스트·클라이언트 공용).

use std::time::Duration;

pub use windows::Win32::Foundation::HWND;
use windows::Win32::Foundation::{HANDLE, HGLOBAL};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber, IsClipboardFormatAvailable,
    OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::System::Ole::CF_UNICODETEXT;

/// 클립보드가 바뀔 때마다 증가하는 번호
pub fn sequence_number() -> u32 {
    unsafe { GetClipboardSequenceNumber() }
}

fn open(hwnd: HWND) -> bool {
    for _ in 0..20 {
        if unsafe { OpenClipboard(Some(hwnd)) }.is_ok() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    false
}

/// 클립보드의 유니코드 텍스트
pub fn get_text(hwnd: HWND) -> Option<String> {
    if !open(hwnd) {
        return None;
    }
    let result = (|| unsafe {
        IsClipboardFormatAvailable(CF_UNICODETEXT.0 as u32).ok()?;
        let h = GetClipboardData(CF_UNICODETEXT.0 as u32).ok()?;
        let hg = HGLOBAL(h.0);
        let p = GlobalLock(hg) as *const u16;
        if p.is_null() {
            return None;
        }
        let units = GlobalSize(hg) / 2;
        let slice = std::slice::from_raw_parts(p, units);
        let len = slice.iter().position(|&c| c == 0).unwrap_or(units);
        let s = String::from_utf16_lossy(&slice[..len]);
        let _ = GlobalUnlock(hg);
        Some(s)
    })();
    unsafe {
        let _ = CloseClipboard();
    }
    result
}

/// 클립보드에 유니코드 텍스트를 넣는다. `hwnd` 는 이 프로세스의 창이어야 한다
/// (NULL 이면 SetClipboardData 가 실패한다).
pub fn set_text(hwnd: HWND, text: &str) -> bool {
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    if !open(hwnd) {
        return false;
    }
    let ok = unsafe {
        (|| {
            EmptyClipboard().ok()?;
            let hg = GlobalAlloc(GMEM_MOVEABLE, wide.len() * 2).ok()?;
            let p = GlobalLock(hg) as *mut u16;
            if p.is_null() {
                return None;
            }
            std::ptr::copy_nonoverlapping(wide.as_ptr(), p, wide.len());
            let _ = GlobalUnlock(hg);
            // 성공하면 메모리 소유권이 시스템으로 넘어간다
            SetClipboardData(CF_UNICODETEXT.0 as u32, Some(HANDLE(hg.0))).ok()?;
            Some(())
        })()
        .is_some()
    };
    unsafe {
        let _ = CloseClipboard();
    }
    ok
}
