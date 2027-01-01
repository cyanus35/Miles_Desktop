//! 가상 모니터. 모니터를 꺼 둔 PC에서는 보통 필요 없고(`keep_drawing`), 처음부터 모니터 없이 켜서
//! 화면이 없거나 아주 작은 PC에서 쓴다.
//!
//! 서명된 오픈 소스 드라이버(packaging/windows/virtual-monitor)를 쓴다. 설치할 때는 드라이버를 윈도우에 등록만 하고
//! 필요할 때 장치를 만든다. 장치는 만든 프로그램이 살아 있는 동안만 있으므로 호스트가 갑자기 꺼져도 남지 않는다.
//! 등록과 장치 만들기에는 관리자 권한이 필요하다.

use std::ffi::c_void;
use std::mem::{size_of, size_of_val};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI32, Ordering};
use std::time::{Duration, Instant};

use windows::core::{w, Error, BOOL, HRESULT, HSTRING, PCWSTR};
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    CM_Locate_DevNodeW, CM_Uninstall_DevNode, DiInstallDriverW, DiUninstallDriverW, SetupSetNonInteractiveMode,
    CM_LOCATE_DEVNODE_PHANTOM, CR_SUCCESS, DIINSTALLDRIVER_FLAGS, DIUNINSTALLDRIVER_FLAGS,
};
use windows::Win32::Devices::Display::{
    DisplayConfigGetDeviceInfo, GetDisplayConfigBufferSizes, QueryDisplayConfig, DISPLAYCONFIG_ADAPTER_NAME,
    DISPLAYCONFIG_DEVICE_INFO_GET_ADAPTER_NAME, DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
    DISPLAYCONFIG_DEVICE_INFO_HEADER, DISPLAYCONFIG_DEVICE_INFO_TYPE, DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_PATH_INFO,
    DISPLAYCONFIG_SOURCE_DEVICE_NAME, QDC_ONLY_ACTIVE_PATHS,
};
use windows::Win32::Devices::Enumeration::Pnp::{
    SWDeviceCapabilitiesDriverRequired, SWDeviceCapabilitiesRemovable, SWDeviceCapabilitiesSilentInstall, SwDeviceClose,
    SwDeviceCreate, HSWDEVICE, SW_DEVICE_CREATE_INFO,
};
use windows::Win32::Foundation::{
    ERROR_GEN_FAILURE, ERROR_INSUFFICIENT_BUFFER, ERROR_NO_MORE_ITEMS, ERROR_SUCCESS, ERROR_TIMEOUT, LUID,
};
use windows::Win32::System::Registry::{
    RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW, HKEY_LOCAL_MACHINE, REG_SZ, RRF_RT_REG_SZ,
};
use windows::Win32::UI::Shell::SHDeleteEmptyKeyW;

use super::display::System;
use crate::headless::Monitors;
use crate::resolution::Display;

/// 만드는 장치: `SWD\Miles_Desktop\VirtualMonitor`
const ENUMERATOR: PCWSTR = w!("Miles_Desktop");
const INSTANCE: PCWSTR = w!("VirtualMonitor");
const DEVICE: PCWSTR = w!("SWD\\Miles_Desktop\\VirtualMonitor");
/// 이 장치가 보여 주는 모니터의 어댑터 경로에 들어 있는 글자
const ADAPTER: &str = "#miles_desktop#virtualmonitor#";
/// MttVDD.inf 에 적힌 하드웨어 ID (NUL 두 개로 끝나는 목록)
const HARDWARE_IDS: PCWSTR = w!("MttVDD\0");
/// 드라이버는 이 레지스트리 값(VDDPATH)에 적힌 폴더에서 설정을 읽는다
const KEY: PCWSTR = w!("SOFTWARE\\MikeTheTech\\VirtualDisplayDriver");
const VALUE: PCWSTR = w!("VDDPATH");
/// 화면이 나올 때까지 기다리는 시간. 보통 1~2초이고, 처음에는 윈도우가 장치를 설치하느라 더 걸린다
const LIMIT: Duration = Duration::from_secs(20);

/// 고를 수 있는 해상도 (모두 60Hz)
const SIZES: [(u32, u32); 14] = [
    (3840, 2160),
    (2880, 1800),
    (2560, 1600),
    (2560, 1440),
    (1920, 1200),
    (1920, 1080),
    (1680, 1050),
    (1600, 900),
    (1440, 900),
    (1366, 768),
    (1280, 1024),
    (1280, 800),
    (1280, 720),
    (1024, 768),
];

fn text(utf16: &[u16]) -> String {
    let end = utf16.iter().position(|&c| c == 0).unwrap_or(utf16.len());
    String::from_utf16_lossy(&utf16[..end])
}

/// 지금 바탕 화면을 보여 주는 모니터
struct Shown {
    /// `\\.\DISPLAY1` 같은 이름
    name: String,
    /// 우리가 꽂은 가상 모니터
    ours: bool,
    /// 정말로 연결되어 있음
    connected: bool,
}

impl Shown {
    fn new(p: &DISPLAYCONFIG_PATH_INFO) -> Shown {
        /// 모니터가 없어진 뒤에도 윈도우가 '있는 셈 치고' 남겨 두었다는 표시 (DISPLAYCONFIG_TARGET_FORCED_AVAILABILITY_*)
        const FORCED: u32 = 0x4 | 0x8 | 0x10;
        fn header<T>(kind: DISPLAYCONFIG_DEVICE_INFO_TYPE, adapter: LUID, id: u32) -> DISPLAYCONFIG_DEVICE_INFO_HEADER {
            DISPLAYCONFIG_DEVICE_INFO_HEADER { r#type: kind, size: size_of::<T>() as u32, adapterId: adapter, id }
        }
        let (source, target) = (&p.sourceInfo, &p.targetInfo);
        let mut name = DISPLAYCONFIG_SOURCE_DEVICE_NAME {
            header: header::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>(
                DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                source.adapterId,
                source.id,
            ),
            ..Default::default()
        };
        let mut adapter = DISPLAYCONFIG_ADAPTER_NAME {
            header: header::<DISPLAYCONFIG_ADAPTER_NAME>(
                DISPLAYCONFIG_DEVICE_INFO_GET_ADAPTER_NAME,
                target.adapterId,
                target.id,
            ),
            ..Default::default()
        };
        // 실패하면 이름이 비어 있다
        unsafe {
            DisplayConfigGetDeviceInfo(&mut name.header);
            DisplayConfigGetDeviceInfo(&mut adapter.header);
        }
        Shown {
            name: text(&name.viewGdiDeviceName),
            ours: text(&adapter.adapterDevicePath).to_ascii_lowercase().contains(ADAPTER),
            connected: target.targetAvailable.as_bool() && target.statusFlags & FORCED == 0,
        }
    }
}

/// 지금 바탕 화면을 보여 주는 모니터들. 알 수 없으면 None
fn shown() -> Option<Vec<Shown>> {
    for _ in 0..3 {
        let (mut paths, mut modes) = (0, 0);
        if unsafe { GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut paths, &mut modes) } != ERROR_SUCCESS {
            return None;
        }
        let mut p = vec![DISPLAYCONFIG_PATH_INFO::default(); paths as usize];
        let mut m = vec![DISPLAYCONFIG_MODE_INFO::default(); modes as usize];
        let (p_ptr, m_ptr) = (p.as_mut_ptr(), m.as_mut_ptr());
        match unsafe { QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS, &mut paths, p_ptr, &mut modes, m_ptr, None) } {
            ERROR_SUCCESS => return Some(p.iter().take(paths as usize).map(Shown::new).collect()),
            // 그 사이에 모니터가 바뀌었다
            ERROR_INSUFFICIENT_BUFFER => continue,
            // 화면을 보여 줄 곳이 하나도 없다
            ERROR_GEN_FAILURE => return Some(Vec::new()),
            _ => return None,
        }
    }
    None
}

/// 모니터 `name` 이 없어졌는데 윈도우가 자리만 남겨 두었는지
pub fn gone(name: &str) -> bool {
    shown().is_some_and(|list| list.iter().any(|s| s.name == name && !s.connected))
}

/// 설치 프로그램이 드라이버를 넣어 두는 곳. 드라이버 설정도 여기에 쓴다
fn folder() -> PathBuf {
    let exe = std::env::current_exe().unwrap_or_default();
    exe.parent().unwrap_or(Path::new("")).join("virtual-monitor")
}

/// 레지스트리에 적힌 드라이버의 설정 폴더. 드라이버를 등록하지 않았으면 None
fn registered() -> Option<PathBuf> {
    let mut buf = [0u16; 260];
    let mut len = size_of_val(&buf) as u32;
    let data = buf.as_mut_ptr().cast();
    let r = unsafe { RegGetValueW(HKEY_LOCAL_MACHINE, KEY, VALUE, RRF_RT_REG_SZ, None, Some(data), Some(&mut len)) };
    (r == ERROR_SUCCESS).then(|| PathBuf::from(text(&buf)))
}

fn register(dir: &Path) -> Result<(), String> {
    let path = HSTRING::from(dir);
    let len = (path.len() + 1) * size_of::<u16>();
    let data = path.as_ptr().cast();
    unsafe { RegSetKeyValueW(HKEY_LOCAL_MACHINE, KEY, VALUE, REG_SZ.0, Some(data), len as u32) }
        .ok()
        .map_err(|e| e.to_string())
}

/// 드라이버 설정 (vdd_settings.xml). 맨 앞의 해상도가 처음 쓰는 해상도가 된다
fn settings(first: (u32, u32)) -> String {
    let sizes = std::iter::once(first).chain(SIZES.into_iter().filter(|s| *s != first));
    let list: String = sizes
        .map(|(w, h)| {
            format!("<resolution><width>{w}</width><height>{h}</height><refresh_rate>60</refresh_rate></resolution>\n")
        })
        .collect();
    format!(
        "<?xml version='1.0' encoding='utf-8'?>\n\
         <!-- Miles Desktop 이 가상 모니터를 켤 때마다 새로 쓰는 파일입니다. -->\n\
         <vdd_settings>\n\
         <monitors><count>1</count></monitors>\n\
         <gpu><friendlyname>default</friendlyname></gpu>\n\
         <resolutions>\n{list}</resolutions>\n\
         <colour><ColourFormat>RGB</ColourFormat></colour>\n\
         <cursor>\n\
         <HardwareCursor>true</HardwareCursor>\n\
         <CursorMaxX>128</CursorMaxX>\n\
         <CursorMaxY>128</CursorMaxY>\n\
         <AlphaCursorSupport>true</AlphaCursorSupport>\n\
         <XorCursorSupportLevel>2</XorCursorSupportLevel>\n\
         </cursor>\n\
         </vdd_settings>\n"
    )
}

/// 장치를 만든 결과
static CREATED: AtomicI32 = AtomicI32::new(0);

unsafe extern "system" fn created(_: HSWDEVICE, result: HRESULT, _: *const c_void, _: PCWSTR) {
    CREATED.store(result.0, Ordering::SeqCst);
}

#[derive(Default)]
pub struct Virtual {
    device: Option<HSWDEVICE>,
}

// SAFETY: 어느 스레드에서나 쓸 수 있는 핸들이다
unsafe impl Send for Virtual {}

impl Virtual {
    fn create(&mut self) -> Result<(), String> {
        CREATED.store(0, Ordering::SeqCst);
        let flags =
            SWDeviceCapabilitiesRemovable.0 | SWDeviceCapabilitiesSilentInstall.0 | SWDeviceCapabilitiesDriverRequired.0;
        let info = SW_DEVICE_CREATE_INFO {
            cbSize: size_of::<SW_DEVICE_CREATE_INFO>() as u32,
            pszInstanceId: INSTANCE,
            pszzHardwareIds: HARDWARE_IDS,
            CapabilityFlags: flags as u32,
            pszDeviceDescription: w!("Miles Desktop"),
            ..Default::default()
        };
        let device = unsafe { SwDeviceCreate(ENUMERATOR, w!("HTREE\\ROOT\\0"), &info, None, Some(created), None) };
        self.device = Some(device.map_err(|e| e.to_string())?);
        Ok(())
    }

    /// 화면이 나올 때까지 기다린다. 반환: 모니터 이름
    fn wait(&self) -> Result<String, String> {
        let start = Instant::now();
        loop {
            let ours = shown().and_then(|list| list.into_iter().find(|s| s.ours && !s.name.is_empty()));
            if let Some(s) = ours {
                return Ok(s.name);
            }
            HRESULT(CREATED.load(Ordering::SeqCst)).ok().map_err(|e| e.to_string())?;
            if start.elapsed() > LIMIT {
                return Err(Error::from(ERROR_TIMEOUT).to_string());
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

impl Monitors for Virtual {
    fn real(&self) -> Option<bool> {
        shown().map(|list| list.iter().any(|s| s.connected && !s.ours))
    }

    fn ready(&self) -> bool {
        registered().is_some()
    }

    fn plug_in(&mut self, size: (u32, u32), exact: bool) -> Result<String, String> {
        // 같은 드라이버를 쓰는 다른 프로그램이 정해 둔 폴더면 그 설정을 그대로 쓴다
        if registered() == Some(folder()) {
            std::fs::write(folder().join("vdd_settings.xml"), settings(size)).map_err(|e| e.to_string())?;
        }
        let name = match self.create().and_then(|()| self.wait()) {
            Ok(name) => name,
            Err(e) => {
                self.unplug();
                return Err(e);
            }
        };
        // 윈도우는 전에 쓰던 해상도를 기억했다가 다시 쓴다
        if exact && !System.current(&name).is_some_and(|m| (m.width, m.height) == size) {
            if let Some(m) = System.modes(&name).iter().find(|m| (m.width, m.height) == size) {
                let _ = System.set(&name, m);
            }
        }
        Ok(name)
    }

    fn unplug(&mut self) {
        if let Some(device) = self.device.take() {
            unsafe { SwDeviceClose(device) };
        }
    }
}

impl Drop for Virtual {
    fn drop(&mut self) {
        self.unplug();
    }
}

/// 설치 프로그램이 부른다: 드라이버를 등록하고, 처음이면 이 컴퓨터에서 되는지 한 번 켜 본다.
/// 처음에는 윈도우가 이 드라이버를 설치해도 되는지 묻는데, `quiet` 면 묻지 않고 실패한다
pub fn install(quiet: bool) -> Result<(), String> {
    let dir = folder();
    let inf = HSTRING::from(dir.join("MttVDD.inf").as_path());
    let mut reboot = BOOL(0);
    let done = unsafe {
        let _ = SetupSetNonInteractiveMode(quiet);
        DiInstallDriverW(None, &inf, DIINSTALLDRIVER_FLAGS(0), Some(&mut reboot))
    };
    match done {
        // 등록은 되었고, 이 드라이버로 바꿀 장치가 없다
        Err(e) if e.code() == ERROR_NO_MORE_ITEMS.to_hresult() => {}
        r => r.map_err(|e| e.to_string())?,
    }
    // 전에 설치했거나, 같은 드라이버를 쓰는 다른 프로그램이 정해 둔 폴더가 있다
    if registered().is_some_and(|d| d.is_dir()) {
        return Ok(());
    }
    register(&dir)?;
    let done = Virtual::default().plug_in((1920, 1080), false).map(|_| ());
    if done.is_err() {
        let _ = remove();
    }
    done
}

/// 제거 프로그램이 부른다: 드라이버를 지운다. 다른 프로그램이 등록한 드라이버는 그대로 둔다
pub fn remove() -> Result<(), String> {
    let dir = folder();
    if registered().as_deref() != Some(&dir) {
        return Ok(());
    }
    let inf = HSTRING::from(dir.join("MttVDD.inf").as_path());
    let mut reboot = BOOL(0);
    unsafe {
        let mut node = 0;
        if CM_Locate_DevNodeW(&mut node, DEVICE, CM_LOCATE_DEVNODE_PHANTOM) == CR_SUCCESS {
            CM_Uninstall_DevNode(node, 0);
        }
        let _ = RegDeleteKeyValueW(HKEY_LOCAL_MACHINE, KEY, VALUE);
        let _ = SHDeleteEmptyKeyW(HKEY_LOCAL_MACHINE, KEY);
        let _ = SHDeleteEmptyKeyW(HKEY_LOCAL_MACHINE, w!("SOFTWARE\\MikeTheTech"));
        DiUninstallDriverW(None, &inf, DIUNINSTALLDRIVER_FLAGS(0), Some(&mut reboot))
    }
    .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 읽기만 한다 (화면이 없는 환경에서는 건너뜀)
    #[test]
    fn sees_the_monitors_of_this_pc() {
        let Some(list) = shown() else { return };
        for s in &list {
            assert!(s.name.starts_with(r"\\.\DISPLAY"), "{}", s.name);
            assert!(!s.ours);
        }
        assert_eq!(Virtual::default().real(), Some(list.iter().any(|s| s.connected)));
    }

    #[test]
    fn best_size_comes_first() {
        let sizes = |first| -> Vec<String> {
            let s = settings(first);
            s.split("<width>").skip(1).map(|t| t[..t.find("</height>").unwrap()].replace("</width><height>", "x")).collect()
        };
        let list = sizes((1680, 1050));
        assert_eq!((list[0].as_str(), list.len()), ("1680x1050", SIZES.len()));
        assert_eq!(list.iter().filter(|s| *s == "1680x1050").count(), 1);
        let list = sizes((1848, 1200));
        assert_eq!((list[0].as_str(), list.len()), ("1848x1200", SIZES.len() + 1));
    }
}
