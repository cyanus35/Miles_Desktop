//! 가상 모니터. 모니터가 하나도 없는 맥에서는 캡처할 화면이 없으므로 시스템의 가상 디스플레이(CGVirtualDisplay)를 꽂는다.
//!
//! 공개되지 않은 시스템 기능이라, 없거나 달라졌으면 꽂지 않는다. 꽂은 모니터는 이 프로그램이 끝나면 저절로 없어진다.

use std::time::{Duration, Instant};

use objc2::rc::{autoreleasepool, Allocated, Retained};
use objc2::runtime::{AnyClass, AnyObject, Bool};
use objc2::{msg_send, sel};
use objc2_foundation::NSString;

use super::ffi::*;
use crate::headless::Monitors;

/// 화면이 나올 때까지 기다리는 시간
const LIMIT: Duration = Duration::from_secs(10);

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGGetOnlineDisplayList(max: u32, displays: *mut CGDirectDisplayID, count: *mut u32) -> i32;
    fn CGDisplayModelNumber(display: CGDirectDisplayID) -> u32;
}

#[link(name = "System")]
extern "C" {
    fn dispatch_get_global_queue(identifier: isize, flags: usize) -> *mut AnyObject;
}

type List = unsafe extern "C" fn(u32, *mut CGDirectDisplayID, *mut u32) -> i32;

fn displays(list: List) -> Option<Vec<CGDirectDisplayID>> {
    let mut ids = [0; 16];
    let mut n = 0;
    let err = unsafe { list(ids.len() as u32, ids.as_mut_ptr(), &mut n) };
    (err == 0).then(|| ids[..n as usize].to_vec())
}

#[derive(Default)]
pub struct Virtual {
    display: Option<Retained<AnyObject>>,
    /// 마지막으로 꽂은 모니터의 번호 (뺀 뒤에도 목록에 잠시 남아 있다)
    id: CGDirectDisplayID,
}

// SAFETY: 어느 스레드에서나 쓸 수 있는 객체이고, 한 번에 한 스레드만 쓴다 (Hub 의 Mutex)
unsafe impl Send for Virtual {}

impl Virtual {
    unsafe fn create(&mut self, (w, h): (u32, u32)) -> Result<(), String> {
        let class = |name| AnyClass::get(name).ok_or("이 macOS 에는 가상 디스플레이가 없습니다");
        let made = |o: Option<Retained<AnyObject>>| o.ok_or("가상 디스플레이를 만들 수 없습니다");

        let about = made(msg_send![class(c"CGVirtualDisplayDescriptor")?, new])?;
        // DISPATCH_QUEUE_PRIORITY_HIGH
        let _: () = msg_send![&*about, setQueue: dispatch_get_global_queue(2, 0)];
        let _: () = msg_send![&*about, setName: &*NSString::from_str("Miles Desktop")];
        let _: () = msg_send![&*about, setMaxPixelsWide: w];
        let _: () = msg_send![&*about, setMaxPixelsHigh: h];
        // 100ppi
        let size = CGSize { width: w as f64 * 0.254, height: h as f64 * 0.254 };
        let _: () = msg_send![&*about, setSizeInMillimeters: size];
        // macOS 는 이 번호들로 모니터를 알아보고 전에 쓰던 해상도로 되돌리므로, 해상도마다 다른 모니터로 보이게 한다
        let _: () = msg_send![&*about, setVendorID: 0x4d44u32];
        let _: () = msg_send![&*about, setProductID: 1u32];
        let _: () = msg_send![&*about, setSerialNum: w << 16 | h];

        let display: Allocated<AnyObject> = msg_send![class(c"CGVirtualDisplay")?, alloc];
        let display = made(msg_send![display, initWithDescriptor: &*about])?;

        // 꽂은 뒤에 해상도를 바꾸면 프로그램이 끝날 때까지 뺄 수 없게 되므로 한 가지만 준다
        let mode: Allocated<AnyObject> = msg_send![class(c"CGVirtualDisplayMode")?, alloc];
        let mode = made(msg_send![mode, initWithWidth: w, height: h, refreshRate: 60.0f64])?;
        let modes: *mut AnyObject = msg_send![class(c"NSArray")?, arrayWithObject: &*mode];
        let settings = made(msg_send![class(c"CGVirtualDisplaySettings")?, new])?;
        let _: () = msg_send![&*settings, setHiDPI: 0u32];
        let _: () = msg_send![&*settings, setModes: modes];
        let ok: Bool = msg_send![&*display, applySettings: &*settings];
        if !ok.as_bool() {
            return Err("가상 디스플레이를 켤 수 없습니다".into());
        }
        self.id = msg_send![&*display, displayID];
        self.display = Some(display);
        Ok(())
    }

    fn wait(&self) -> Result<(), String> {
        let start = Instant::now();
        while !displays(CGGetActiveDisplayList).is_some_and(|ids| ids.contains(&self.id)) {
            if start.elapsed() > LIMIT {
                return Err(format!("{}초를 기다려도 화면이 나오지 않습니다", LIMIT.as_secs()));
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        Ok(())
    }
}

impl Monitors for Virtual {
    fn real(&self) -> Option<bool> {
        /// 모니터가 없을 때 시스템이 대신 만들어 두는 디스플레이의 모델 번호 ('virt')
        const STAND_IN: u32 = u32::from_be_bytes(*b"virt");
        let real = |id: &CGDirectDisplayID| *id != self.id && unsafe { CGDisplayModelNumber(*id) } != STAND_IN;
        displays(CGGetOnlineDisplayList).map(|ids| ids.iter().any(real))
    }

    fn ready(&self) -> bool {
        let has = |class, methods: &[_]| {
            AnyClass::get(class).is_some_and(|c| methods.iter().all(|&m| c.instance_method(m).is_some()))
        };
        has(c"CGVirtualDisplay", &[sel!(initWithDescriptor:), sel!(applySettings:), sel!(displayID)])
            && has(c"CGVirtualDisplayMode", &[sel!(initWithWidth:height:refreshRate:)])
            && has(c"CGVirtualDisplaySettings", &[sel!(setModes:), sel!(setHiDPI:)])
            && has(
                c"CGVirtualDisplayDescriptor",
                &[
                    sel!(setQueue:),
                    sel!(setName:),
                    sel!(setMaxPixelsWide:),
                    sel!(setMaxPixelsHigh:),
                    sel!(setSizeInMillimeters:),
                    sel!(setVendorID:),
                    sel!(setProductID:),
                    sel!(setSerialNum:),
                ],
            )
    }

    fn plug_in(&mut self, size: (u32, u32), _exact: bool) -> Result<String, String> {
        let done = autoreleasepool(|_| unsafe { self.create(size) }).and_then(|()| self.wait());
        match done {
            Ok(()) => Ok(self.id.to_string()),
            Err(e) => {
                self.unplug();
                Err(e)
            }
        }
    }

    fn unplug(&mut self) {
        autoreleasepool(|_| self.display = None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 실제로 꽂았다 뺀다: cargo test -p miles-host -- --ignored virtual_monitor
    #[test]
    #[ignore = "화면이 잠깐 바뀐다"]
    fn plugs_in_and_out() {
        let mut v = Virtual::default();
        assert!(v.ready());
        let before = displays(CGGetActiveDisplayList).unwrap();
        let real = v.real();
        let name = v.plug_in((1680, 1050), true).unwrap();
        assert_eq!(v.real(), real);
        let monitors = crate::platform::capture::enumerate_monitors().unwrap();
        let m = monitors.iter().find(|m| m.key() == name).unwrap();
        assert_eq!((m.rect.width(), m.rect.height()), (1680, 1050));
        v.unplug();
        std::thread::sleep(Duration::from_secs(3));
        assert_eq!(displays(CGGetActiveDisplayList).unwrap(), before);
    }
}
