//! Windows 클립보드 텍스트 동기화 (유니코드 텍스트만).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::Arc;
use std::time::Duration;

use windows::core::w;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, DispatchMessageW, MsgWaitForMultipleObjects, PeekMessageW, TranslateMessage,
    HWND_MESSAGE, MSG, PM_REMOVE, QS_ALLINPUT, WINDOW_EX_STYLE, WINDOW_STYLE,
};

use miles_common::proto::{to_unix_newlines, to_windows_newlines, HostMsg, MAX_CLIPBOARD_BYTES};
use miles_common::winclip::{get_text, sequence_number, set_text};

/// 클립보드 감시 스레드.
/// - 호스트에서 복사하면 `out` 으로 클라이언트에 전송
/// - `incoming` 으로 받은 텍스트를 호스트 클립보드에 설정
pub fn run(out: Sender<Vec<u8>>, incoming: Receiver<String>, stop: Arc<AtomicBool>) {
    let hwnd = match unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("STATIC"),
            w!("MilesDesktopClipboard"),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            None,
            None,
        )
    } {
        Ok(h) => h,
        Err(e) => {
            miles_common::log!("클립보드 창 생성 실패 (동기화 비활성): {e}");
            return;
        }
    };

    let mut last_seq = sequence_number();
    let mut last_text: Option<String> = None;
    while !stop.load(Ordering::Relaxed) {
        unsafe {
            MsgWaitForMultipleObjects(None, false, 150, QS_ALLINPUT);
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        while let Ok(text) = incoming.try_recv() {
            if last_text.as_deref() == Some(text.as_str()) {
                continue;
            }
            if set_text(hwnd, &to_windows_newlines(&text)) {
                last_seq = sequence_number();
                last_text = Some(text);
            }
        }
        let seq = sequence_number();
        if seq != last_seq {
            last_seq = seq;
            // 다른 프로그램이 복사를 마무리할 시간을 조금 준다
            std::thread::sleep(Duration::from_millis(30));
            if let Some(t) = get_text(hwnd) {
                let t = to_unix_newlines(&t);
                if !t.is_empty() && t.len() <= MAX_CLIPBOARD_BYTES && last_text.as_deref() != Some(t.as_str()) {
                    let _ = out.send(HostMsg::Clipboard { text: t.clone() }.encode());
                    last_text = Some(t);
                }
            }
        }
    }
    unsafe {
        let _ = DestroyWindow(hwnd);
    }
}
