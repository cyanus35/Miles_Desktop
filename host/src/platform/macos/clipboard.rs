//! macOS 클립보드(NSPasteboard) 텍스트 동기화. 변경 카운터를 150ms 마다 확인한다.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use objc2::msg_send;
use objc2::rc::{autoreleasepool, Retained};
use objc2::runtime::{AnyClass, AnyObject, Bool};
use objc2_foundation::NSString;

use miles_common::clip::{Clip, ClipSync, Clipboard};
use miles_common::proto::{to_unix_newlines, HostMsg};

#[link(name = "AppKit", kind = "framework")]
extern "C" {
    static NSPasteboardTypeString: &'static NSString;
}

fn general_pasteboard() -> Option<Retained<AnyObject>> {
    let cls = AnyClass::get(c"NSPasteboard")?;
    unsafe { msg_send![cls, generalPasteboard] }
}

struct Pasteboard;

impl Clipboard for Pasteboard {
    fn seq(&mut self) -> i64 {
        autoreleasepool(|_| match general_pasteboard() {
            Some(pb) => {
                let n: isize = unsafe { msg_send![&pb, changeCount] };
                n as i64
            }
            None => -1,
        })
    }

    fn read(&mut self) -> Clip {
        autoreleasepool(|_| {
            let Some(pb) = general_pasteboard() else { return Clip::Other };
            let s: Option<Retained<NSString>> = unsafe { msg_send![&pb, stringForType: NSPasteboardTypeString] };
            s.map_or(Clip::Other, |s| Clip::Text(to_unix_newlines(&s.to_string())))
        })
    }

    fn write(&mut self, text: &str) -> bool {
        autoreleasepool(|_| {
            let Some(pb) = general_pasteboard() else { return false };
            let ns = NSString::from_str(&to_unix_newlines(text));
            unsafe {
                let _: isize = msg_send![&pb, clearContents];
                let ok: Bool = msg_send![&pb, setString: &*ns, forType: NSPasteboardTypeString];
                ok.as_bool()
            }
        })
    }
}

/// 기기에서 받은 글을 클립보드 스레드에 넘긴다. 넘기면 스레드가 바로 깨어난다
#[derive(Default)]
pub struct Inbox {
    text: Mutex<Option<String>>,
    arrived: Condvar,
}

impl Inbox {
    pub fn new() -> Inbox {
        Inbox::default()
    }

    pub fn put(&self, text: String) {
        *self.text.lock().unwrap() = Some(text);
        self.wake();
    }

    pub fn wake(&self) {
        self.arrived.notify_all();
    }

    fn wait(&self, limit: Duration) -> Option<String> {
        let t = self.text.lock().unwrap();
        self.arrived.wait_timeout_while(t, limit, |t| t.is_none()).unwrap().0.take()
    }
}

/// 클립보드 스레드.
/// - 이 컴퓨터에서 복사하면 `out` 으로 기기에 보낸다
/// - `inbox` 로 받은 글을 이 컴퓨터의 클립보드에 넣는다
pub fn run(out: Sender<Vec<u8>>, inbox: Arc<Inbox>, stop: Arc<AtomicBool>) {
    let mut clip = Pasteboard;
    let mut sync = ClipSync::from_now(&mut clip);
    while !stop.load(Ordering::Relaxed) {
        if let Some(text) = inbox.wait(Duration::from_millis(150)) {
            sync.receive(text, Instant::now());
        }
        sync.apply(&mut clip, Instant::now());
        if let Some(text) = sync.poll(&mut clip, Instant::now()) {
            let _ = out.send(HostMsg::Clipboard { text }.encode());
        }
    }
}
