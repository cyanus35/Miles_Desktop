//! Windows 클립보드 텍스트 동기화 (유니코드 텍스트만).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows::core::w;
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_FAILED};
use windows::Win32::System::DataExchange::AddClipboardFormatListener;
use windows::Win32::System::Threading::{CreateEventW, SetEvent};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, DispatchMessageW, MsgWaitForMultipleObjects, PeekMessageW, TranslateMessage,
    HWND_MESSAGE, MSG, PM_REMOVE, QS_ALLINPUT, WINDOW_EX_STYLE, WINDOW_STYLE,
};

use miles_common::clip::ClipSync;
use miles_common::proto::HostMsg;
use miles_common::winclip::WinClipboard;

/// 기기에서 받은 글을 클립보드 스레드에 넘긴다. 넘기면 스레드가 바로 깨어난다
pub struct Inbox {
    text: Mutex<Option<String>>,
    event: HANDLE,
}

// 이벤트 핸들은 여러 스레드에서 써도 된다
unsafe impl Send for Inbox {}
unsafe impl Sync for Inbox {}

impl Inbox {
    pub fn new() -> Inbox {
        Inbox { text: Mutex::new(None), event: unsafe { CreateEventW(None, false, false, None) }.unwrap_or_default() }
    }

    pub fn put(&self, text: String) {
        *self.text.lock().unwrap() = Some(text);
        self.wake();
    }

    pub fn wake(&self) {
        unsafe {
            let _ = SetEvent(self.event);
        }
    }

    fn take(&self) -> Option<String> {
        self.text.lock().unwrap().take()
    }
}

impl Drop for Inbox {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.event);
        }
    }
}

/// 클립보드 스레드.
/// - 이 컴퓨터에서 복사하면 `out` 으로 기기에 보낸다
/// - `inbox` 로 받은 글을 이 컴퓨터의 클립보드에 넣는다
pub fn run(out: Sender<Vec<u8>>, inbox: Arc<Inbox>, stop: Arc<AtomicBool>) {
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

    // 클립보드가 바뀌면 창에 메시지가 와서 깨어난다. 등록하지 못했으면 자주 확인한다
    let every = if unsafe { AddClipboardFormatListener(hwnd) }.is_ok() { 1000 } else { 150 };
    let mut clip = WinClipboard(hwnd);
    let mut sync = ClipSync::from_now(&mut clip);
    while !stop.load(Ordering::Relaxed) {
        unsafe {
            let wait = if sync.unfinished() { 150 } else { every };
            if MsgWaitForMultipleObjects(Some(&[inbox.event]), false, wait, QS_ALLINPUT) == WAIT_FAILED {
                std::thread::sleep(Duration::from_millis(150));
            }
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        if let Some(text) = inbox.take() {
            sync.receive(text, Instant::now());
        }
        sync.apply(&mut clip, Instant::now());
        if sync.changed(&mut clip) {
            // 다른 프로그램이 복사를 마무리할 시간을 조금 준다
            std::thread::sleep(Duration::from_millis(30));
            if let Some(text) = sync.poll(&mut clip, Instant::now()) {
                let _ = out.send(HostMsg::Clipboard { text }.encode());
            }
        }
    }
    unsafe {
        let _ = DestroyWindow(hwnd);
    }
}
