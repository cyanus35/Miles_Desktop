//! 창 + 입력 처리 (winit).

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalPosition};
use winit::event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoopProxy};
use winit::keyboard::{KeyCode, ModifiersState, PhysicalKey};
use winit::window::{CursorIcon, CustomCursor, Fullscreen, Window, WindowId};

use miles_common::clip::ClipSync;
use miles_common::{autofit, log};
use miles_common::proto::{button, ClientMsg};

use crate::keymap::{map_key, KeyOptions, Mapped};
use crate::net::{self, NetEvent, NetHandle, VideoSink};

#[derive(Clone, Debug)]
pub struct ClientOptions {
    pub host: String,
    pub key: String,
    pub keys: KeyOptions,
    pub scroll_speed: f64,
    pub clipboard: bool,
    /// 원격 컴퓨터의 소리를 켠 채로 시작
    pub audio: bool,
    pub view_only: bool,
    /// 호스트가 해상도를 이 화면에 맞추게 한다 (대시보드의 '최적 해상도 자동 선택' 이 꺼져 있으면 이 값과 상관없이 맞추지 않음)
    pub auto_resolution: bool,
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub soft: bool,
    pub fullscreen: bool,
    /// Windows: 창이 활성일 때 Win 키·Alt+Tab 같은 시스템 단축키도 원격으로 보낸다
    #[cfg_attr(not(windows), allow(dead_code))]
    pub capture_keys: bool,
    /// 연결 전 창 제목에 쓸 기기 이름 (대시보드가 넘겨줌)
    pub name: String,
    /// 다시 시도해도 소용없는 오류(접속 키 불일치 등)면 "FATAL: 이유" 를 출력하고 종료 (대시보드가 이유를 표시)
    pub exit_on_fatal: bool,
    /// 5초마다 수신 프레임 수/지연을 터미널에 출력
    pub stats: bool,
    /// 설정이 없어서 연결할 수 없을 때 창 제목에 보여줄 안내
    pub config_error: Option<String>,
    /// 상태 폴더 (이 기기가 원격 제어되는 중인지 확인: common::presence)
    pub state_dir: std::path::PathBuf,
}

enum Renderer {
    #[cfg(target_os = "macos")]
    Vt(crate::mac::vt::VtRenderer),
    #[cfg(soft)]
    Soft(crate::soft::SoftRenderer),
}

pub struct App {
    opts: ClientOptions,
    proxy: EventLoopProxy<NetEvent>,
    window: Option<Arc<Window>>,
    renderer: Option<Renderer>,
    net: Option<NetHandle>,

    // 원격 화면
    frame: Option<(u32, u32)>,
    sized_once: bool,
    host_name: String,
    monitor: (u8, u8),
    status: String,
    rtt: Option<f64>,
    connected: bool,
    last_title: String,
    /// 대시보드가 읽는 상태 로그: 같은 내용을 반복해서 쓰지 않도록
    last_logged: String,
    last_key_request: Instant,
    frames: u64,
    stats_at: Instant,
    stats_frames: u64,

    // 입력
    mods: ModifiersState,
    focused: bool,
    pending_win: Option<u16>,
    win_down: Option<u16>,
    swallowed: HashSet<KeyCode>,
    /// Windows 훅 경로: 눌려 있는 (스캔코드, 확장) / 단축키로 쓰여 떼기를 보내지 않을 키
    raw_held: HashSet<(u16, bool)>,
    raw_swallowed: HashSet<(u16, bool)>,
    scroll_acc: (f64, f64),
    /// 창 안에 있는 포인터의 자리 (창 좌표)
    pointer: Option<PhysicalPosition<f64>>,
    /// 호스트에 알려 준 자리 (원격 화면 좌표). 다시 연결되거나 모니터가 바뀌면 다시 알린다
    sent_pos: Option<(u16, u16)>,

    // 커서
    cursors: HashMap<u32, CustomCursor>,
    host_cursor_visible: bool,

    // 클립보드 / Caps Lock (macOS, Windows)
    clip: ClipSync,
    caps: Option<bool>,
    next_poll: Instant,
    #[cfg(target_os = "macos")]
    _activity: Option<objc2::rc::Retained<objc2::runtime::AnyObject>>,
}

impl App {
    pub fn new(opts: ClientOptions, proxy: EventLoopProxy<NetEvent>) -> Self {
        let name = opts.name.clone();
        App {
            opts,
            proxy,
            window: None,
            renderer: None,
            net: None,
            frame: None,
            sized_once: false,
            host_name: name,
            monitor: (0, 1),
            status: crate::i18n::starting(),
            rtt: None,
            connected: false,
            last_title: String::new(),
            last_logged: String::new(),
            last_key_request: Instant::now() - Duration::from_secs(5),
            frames: 0,
            stats_at: Instant::now(),
            stats_frames: 0,
            mods: ModifiersState::empty(),
            focused: false,
            pending_win: None,
            win_down: None,
            swallowed: HashSet::new(),
            raw_held: HashSet::new(),
            raw_swallowed: HashSet::new(),
            scroll_acc: (0.0, 0.0),
            pointer: None,
            sent_pos: None,
            cursors: HashMap::new(),
            host_cursor_visible: true,
            clip: ClipSync::default(),
            caps: None,
            next_poll: Instant::now(),
            #[cfg(target_os = "macos")]
            _activity: None,
        }
    }

    /// 상태 한 줄을 로그로 (같은 줄 반복은 생략)
    fn log_state(&mut self, line: String) {
        if line != self.last_logged {
            log!("{line}");
            self.last_logged = line;
        }
    }

    fn send(&self, msg: ClientMsg) {
        if let Some(n) = &self.net {
            n.send(&msg);
        }
    }

    fn send_input(&self, msg: ClientMsg) {
        if !self.opts.view_only && self.connected {
            self.send(msg);
        }
    }

    fn update_title(&mut self) {
        let Some(w) = &self.window else { return };
        let title = if self.connected {
            let mut t = format!("Miles Desktop — {}", self.host_name);
            if let Some((fw, fh)) = self.frame {
                t.push_str(&format!(" · {fw}×{fh}"));
            }
            if self.monitor.1 > 1 {
                t.push_str(&format!(" · {}", crate::i18n::monitor(self.monitor.0 + 1, self.monitor.1)));
            }
            if let Some(r) = self.rtt {
                t.push_str(&format!(" · {r:.0}ms"));
            }
            if self.net.as_ref().is_some_and(|n| !n.audio()) {
                t.push_str(&format!(" · {}", crate::i18n::muted()));
            }
            if !self.status.is_empty() {
                t.push_str(&format!(" · {}", self.status));
            }
            t
        } else if !self.host_name.is_empty() {
            format!("Miles Desktop — {} · {}", self.host_name, self.status)
        } else {
            format!("Miles Desktop — {}", self.status)
        };
        if title != self.last_title {
            w.set_title(&title);
            self.last_title = title;
        }
    }

    fn request_keyframe(&mut self) {
        if self.last_key_request.elapsed() > Duration::from_millis(500) {
            self.last_key_request = Instant::now();
            self.send(ClientMsg::RequestKeyframe);
        }
    }

    /// 창 좌표(물리 픽셀) → 원격 프레임 좌표. 화면 비율 유지(레터박스) 계산은 렌더러와 동일.
    fn to_frame(&self, pos: PhysicalPosition<f64>) -> Option<(u16, u16)> {
        let (fw, fh) = self.frame?;
        let size = self.window.as_ref()?.inner_size();
        if size.width == 0 || size.height == 0 {
            return None;
        }
        let (fw, fh) = (fw as f64, fh as f64);
        let scale = (size.width as f64 / fw).min(size.height as f64 / fh);
        let ox = (size.width as f64 - fw * scale) / 2.0;
        let oy = (size.height as f64 - fh * scale) / 2.0;
        let x = ((pos.x - ox) / scale).clamp(0.0, fw - 1.0);
        let y = ((pos.y - oy) / scale).clamp(0.0, fh - 1.0);
        Some((x as u16, y as u16))
    }

    /// 포인터가 있는 자리를 호스트에 알린다. 이미 알려 준 자리면 보내지 않는다
    fn send_pointer(&mut self) {
        if self.opts.view_only || !self.connected {
            return;
        }
        let Some(p) = self.pointer.and_then(|p| self.to_frame(p)) else { return };
        if self.sent_pos != Some(p) {
            self.sent_pos = Some(p);
            self.send(ClientMsg::MouseMove { x: p.0, y: p.1 });
        }
    }

    /// 눌린 키 기록을 지운다
    fn forget_keys(&mut self) {
        self.pending_win = None;
        self.win_down = None;
        self.swallowed.clear();
        self.raw_held.clear();
        self.raw_swallowed.clear();
    }

    fn release_everything(&mut self) {
        self.forget_keys();
        self.send_input(ClientMsg::ReleaseAll);
    }

    /// 연결이 끊겼다: 다음 연결이 이전 연결의 키·포인터 상태를 이어받지 않게 하고, 숨겨 둔 포인터를 다시 보인다
    fn lost_connection(&mut self) {
        self.connected = false;
        self.rtt = None;
        self.forget_keys();
        self.update_key_capture();
        self.host_cursor_visible = true;
        if let Some(w) = &self.window {
            w.set_cursor(CursorIcon::Default);
            w.set_cursor_visible(true);
        }
    }

    /// 보류 중인 Windows 키를 실제로 누른다 (다른 키와 조합될 때).
    fn flush_pending_win(&mut self) {
        if let Some(sc) = self.pending_win.take() {
            self.win_down = Some(sc);
            self.send_input(ClientMsg::Key { scancode: sc, extended: true, down: true });
        }
    }

    fn handle_hotkey(&mut self, code: KeyCode, el: &ActiveEventLoop) -> bool {
        let m = self.mods;
        if !(m.control_key() && m.alt_key() && m.super_key()) {
            return false;
        }
        self.run_hotkey(code, el)
    }

    /// 단축키 (Control+Option+Command 또는 Ctrl+Alt+Win 과 함께): F 전체 화면, M 다음 모니터, S 소리, Q 종료
    fn run_hotkey(&mut self, code: KeyCode, el: &ActiveEventLoop) -> bool {
        match code {
            KeyCode::KeyF => {
                if let Some(w) = &self.window {
                    let fs = w.fullscreen().is_some();
                    w.set_fullscreen(if fs { None } else { Some(Fullscreen::Borderless(None)) });
                }
            }
            KeyCode::KeyM => self.send(ClientMsg::NextMonitor),
            KeyCode::KeyS => {
                if let Some(n) = &self.net {
                    n.set_audio(!n.audio());
                }
                self.update_title();
            }
            KeyCode::KeyQ => {
                self.release_everything();
                el.exit();
            }
            _ => return false,
        }
        // 단축키에 쓴 Windows 키는 원격으로 보내지 않는다
        self.pending_win = None;
        true
    }

    fn on_key(&mut self, code: KeyCode, pressed: bool, repeat: bool, el: &ActiveEventLoop) {
        if pressed && !repeat && self.handle_hotkey(code, el) {
            self.swallowed.insert(code);
            return;
        }
        if !pressed && self.swallowed.remove(&code) {
            return;
        }
        #[cfg(target_os = "macos")]
        if pressed {
            self.sync_caps_lock();
        }
        self.apply_key(map_key(code, &self.opts.keys), pressed, repeat);
    }

    /// Windows 키보드 훅으로 받은 키
    #[cfg(windows)]
    fn on_raw_key(&mut self, k: crate::win::RawKey, el: &ActiveEventLoop) {
        // 프로그램이 넣은 키는 스캔코드가 없을 수 있다: 서로 다른 키가 같은 키로 보이지 않게 가상 키로 구별한다
        let id = (if k.scan == 0 { 0x100 | k.vk } else { k.scan }, k.extended);
        let repeat = k.down && !self.raw_held.insert(id);
        if !k.down {
            self.raw_held.remove(&id);
        }
        if k.down && !repeat && !k.extended {
            let held = |sc: u16, ext: Option<bool>| {
                self.raw_held.iter().any(|&(s, e)| s == sc && ext.is_none_or(|x| x == e))
            };
            let combo = held(0x1D, None) && held(0x38, None) && (held(0x5B, Some(true)) || held(0x5C, Some(true)));
            let code = match k.scan {
                0x21 => Some(KeyCode::KeyF),
                0x32 => Some(KeyCode::KeyM),
                0x1F => Some(KeyCode::KeyS),
                0x10 => Some(KeyCode::KeyQ),
                _ => None,
            };
            if let (true, Some(code)) = (combo, code) {
                if self.run_hotkey(code, el) {
                    self.raw_swallowed.insert(id);
                    return;
                }
            }
        }
        if !k.down && self.raw_swallowed.remove(&id) {
            return;
        }
        self.apply_key(crate::keymap::map_raw(k.vk, k.scan, k.extended), k.down, repeat);
    }

    fn apply_key(&mut self, mapped: Mapped, pressed: bool, repeat: bool) {
        match mapped {
            Mapped::Ignore => {}
            Mapped::LazyWin(sc) => {
                if pressed {
                    if self.win_down.is_none() && !repeat {
                        self.pending_win = Some(sc);
                    }
                } else {
                    // 맥: ⌘ 단독 입력은 무시 (⌘+Space, ⌘+Tab 같은 맥 단축키가 시작 메뉴를 열지 않도록)
                    // Windows: Win 키만 눌렀다 떼면 원격 시작 메뉴를 연다
                    if self.pending_win == Some(sc) {
                        self.pending_win = None;
                        if self.opts.keys.solo_win {
                            self.send_input(ClientMsg::Key { scancode: sc, extended: true, down: true });
                            self.send_input(ClientMsg::Key { scancode: sc, extended: true, down: false });
                        }
                    }
                    if self.win_down == Some(sc) {
                        self.win_down = None;
                        self.send_input(ClientMsg::Key { scancode: sc, extended: true, down: false });
                    }
                }
            }
            Mapped::Scan(scancode, extended) => {
                if pressed {
                    self.flush_pending_win();
                }
                self.send_input(ClientMsg::Key { scancode, extended, down: pressed });
            }
            Mapped::Vk(vk) => {
                if pressed {
                    self.flush_pending_win();
                }
                self.send_input(ClientMsg::VirtualKey { vk, down: pressed });
            }
        }
    }

    /// 원격 Caps Lock 을 내 컴퓨터 상태와 맞춘다.
    /// 맥: winit 이 Caps Lock 을 키 이벤트로 주지 않으므로 키를 누를 때마다 확인.
    /// Windows: Caps Lock 키 자체를 양쪽에 보내므로 창이 활성화되거나 연결될 때만 확인.
    #[cfg(any(target_os = "macos", windows))]
    fn sync_caps_lock(&mut self) {
        #[cfg(target_os = "macos")]
        let on = crate::mac::sys::caps_lock_on();
        #[cfg(windows)]
        let on = crate::win::caps_lock_on();
        if self.caps != Some(on) && self.connected {
            self.caps = Some(on);
            self.send_input(ClientMsg::CapsLock { on });
        }
    }

    /// 호스트에서 받은 글을 이 컴퓨터의 클립보드에 넣고, 창이 활성이면 여기서 복사한 글을 호스트로 보낸다
    #[cfg(any(target_os = "macos", windows))]
    fn sync_clipboard(&mut self) {
        if !self.opts.clipboard {
            return;
        }
        #[cfg(target_os = "macos")]
        let mut c = crate::mac::sys::Pasteboard;
        #[cfg(windows)]
        let mut c = crate::win::clipboard(self.hwnd());
        let now = Instant::now();
        self.clip.apply(&mut c, now);
        if self.connected && self.focused {
            if let Some(text) = self.clip.poll(&mut c, now) {
                self.send(ClientMsg::Clipboard { text });
            }
        }
    }

    #[cfg(windows)]
    fn hwnd(&self) -> isize {
        self.window.as_deref().map(crate::win::hwnd_of).unwrap_or(0)
    }

    /// Windows: 연결 중이고 창이 활성일 때만 키를 가로챈다
    fn update_key_capture(&self) {
        #[cfg(windows)]
        crate::win::set_capture(self.opts.capture_keys && self.focused && self.connected && !self.opts.view_only);
    }

    fn count_frame(&mut self) {
        self.frames += 1;
        if !self.opts.stats {
            return;
        }
        let dt = self.stats_at.elapsed().as_secs_f64();
        if dt >= 5.0 {
            let n = self.frames - self.stats_frames;
            log!(
                "수신 {:.1} fps · 왕복 {} · 누적 {} 프레임",
                n as f64 / dt,
                self.rtt.map(|r| format!("{r:.1}ms")).unwrap_or_else(|| "-".into()),
                self.frames
            );
            self.stats_at = Instant::now();
            self.stats_frames = self.frames;
        }
    }

    /// 호스트가 해상도를 맞출 크기: 창이 있는 모니터의 픽셀 수. 맞추지 않을 때는 (0, 0)
    fn screen_size(&self) -> Option<(u16, u16)> {
        if self.opts.view_only || !self.opts.auto_resolution || !autofit::enabled(&self.opts.state_dir) {
            return Some((0, 0));
        }
        let mon = self.window.as_ref()?.current_monitor()?;
        let (w, h) = (mon.size().width, mon.size().height);
        // 맥은 바탕 화면을 실제보다 많은 픽셀로 그린 뒤 줄여서 보여 주기도 한다: 그때는 실제 픽셀 수가 기준이다
        #[cfg(target_os = "macos")]
        let (w, h) = {
            use winit::platform::macos::MonitorHandleExtMacOS;
            crate::mac::sys::native_pixels(mon.native_id()).filter(|n| n.0 < w).unwrap_or((w, h))
        };
        Some((w.min(u16::MAX as u32) as u16, h.min(u16::MAX as u32) as u16))
    }

    fn fit_window_once(&mut self, fw: u32, fh: u32) {
        if self.sized_once {
            return;
        }
        self.sized_once = true;
        let Some(w) = &self.window else { return };
        let Some(mon) = w.current_monitor() else { return };
        let sf = mon.scale_factor();
        let ms = mon.size();
        let avail_w = ms.width as f64 / sf * 0.94;
        let avail_h = ms.height as f64 / sf * 0.86;
        let s = (avail_w / fw as f64).min(avail_h / fh as f64);
        let (lw, lh) = ((fw as f64 * s).round(), (fh as f64 * s).round());
        // 제목 표시줄 등 테두리 크기는 현재 창에서 구한다
        let deco_w = w.outer_size().width.saturating_sub(w.inner_size().width) as f64;
        let deco_h = w.outer_size().height.saturating_sub(w.inner_size().height) as f64;
        let _ = w.request_inner_size(LogicalSize::new(lw, lh));
        // 창이 화면 밖으로 넘어가지 않도록 모니터 가운데로 옮긴다
        let mp = mon.position();
        let ow = lw * sf + deco_w;
        let oh = lh * sf + deco_h;
        let x = mp.x as f64 + ((ms.width as f64 - ow) / 2.0).max(0.0);
        let y = mp.y as f64 + ((ms.height as f64 - oh) / 2.0).max(0.0);
        w.set_outer_position(PhysicalPosition::new(x.round() as i32, y.round() as i32));
    }
}

impl ApplicationHandler<NetEvent> for App {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        #[allow(unused_mut)]
        let mut attrs = Window::default_attributes()
            .with_title(if self.opts.name.is_empty() { "Miles Desktop".to_string() } else { format!("Miles Desktop — {}", self.opts.name) })
            .with_inner_size(LogicalSize::new(1280.0, 760.0))
            .with_min_inner_size(LogicalSize::new(320.0, 200.0));
        #[cfg(windows)]
        {
            use winit::platform::windows::{IconExtWindows, WindowAttributesExtWindows};
            if let Ok(icon) = winit::window::Icon::from_resource(1, None) {
                attrs = attrs.with_window_icon(Some(icon.clone())).with_taskbar_icon(Some(icon));
            }
        }
        let window = match el.create_window(attrs) {
            Ok(w) => Arc::new(w),
            Err(e) => {
                log!("창을 만들 수 없습니다: {e}");
                el.exit();
                return;
            }
        };
        self.window = Some(window.clone());
        #[cfg(windows)]
        crate::win::start_key_hook(self.proxy.clone(), &window);

        if let Some(err) = self.opts.config_error.clone() {
            self.status = err;
            self.update_title();
            return;
        }

        // 렌더러 + 네트워크
        #[allow(unused_mut)]
        let mut sink = VideoSink::Forward;
        #[cfg(target_os = "macos")]
        if !self.opts.soft {
            use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
            let view = window.window_handle().ok().and_then(|h| match h.as_raw() {
                RawWindowHandle::AppKit(a) => Some(a.ns_view.as_ptr()),
                _ => None,
            });
            match view.map(crate::mac::vt::VtRenderer::new) {
                Some(Ok(r)) => self.renderer = Some(Renderer::Vt(r)),
                Some(Err(e)) => log!("하드웨어 디코더 초기화 실패: {e}"),
                None => log!("NSView 를 얻지 못했습니다"),
            }
        }
        #[cfg(soft)]
        if self.renderer.is_none() {
            let slot = crate::soft::SharedFrame::default();
            match crate::soft::SoftRenderer::new(window.clone(), slot.clone()) {
                Ok(r) => {
                    self.renderer = Some(Renderer::Soft(r));
                    sink = VideoSink::Soft(crate::soft::SoftDecoder::new(slot));
                }
                Err(e) => log!("소프트웨어 렌더러 초기화 실패: {e}"),
            }
        }
        if self.renderer.is_none() {
            self.status = crate::i18n::render_failed();
            self.update_title();
            return;
        }

        #[cfg(target_os = "macos")]
        {
            self._activity = crate::mac::sys::begin_latency_critical_activity();
        }
        if self.opts.fullscreen {
            window.set_fullscreen(Some(Fullscreen::Borderless(None)));
            self.sized_once = true;
        }
        self.net = Some(net::start(
            self.opts.host.clone(),
            self.opts.key.clone(),
            self.proxy.clone(),
            sink,
            self.opts.state_dir.clone(),
            net::Options {
                audio: self.opts.audio,
                stats: self.opts.stats,
                screen: self.screen_size().unwrap_or_default(),
            },
        ));
    }

    fn window_event(&mut self, el: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => {
                self.release_everything();
                if let Some(n) = &self.net {
                    n.quit();
                }
                el.exit();
            }
            WindowEvent::RedrawRequested => {
                #[cfg(soft)]
                if let Some(Renderer::Soft(r)) = &mut self.renderer {
                    r.redraw();
                }
            }
            WindowEvent::Resized(_) => {
                if let Some(w) = &self.window {
                    w.request_redraw();
                }
            }
            WindowEvent::Focused(f) => {
                self.focused = f;
                self.update_key_capture();
                if !f {
                    // 포커스를 잃으면 눌린 키를 모두 떼서 '키 끼임' 방지
                    self.release_everything();
                } else {
                    self.mods = ModifiersState::empty();
                    #[cfg(any(target_os = "macos", windows))]
                    {
                        self.caps = None;
                        self.sync_caps_lock();
                        self.sync_clipboard();
                    }
                }
            }
            WindowEvent::ModifiersChanged(m) => self.mods = m.state(),
            WindowEvent::KeyboardInput { event, is_synthetic, .. } => {
                // 포커스 변경 시 winit 이 만들어내는 가짜 키 이벤트는 무시 (ReleaseAll 로 처리)
                if is_synthetic {
                    return;
                }
                // Windows: 훅이 가로챈 키는 on_raw_key 로 가고 창에는 오지 않는다. 훅이 일부러 지나가게 둔 키만 넘어간다
                #[cfg(windows)]
                if crate::win::let_through(event.physical_key) {
                    return;
                }
                if let PhysicalKey::Code(code) = event.physical_key {
                    self.on_key(code, event.state == ElementState::Pressed, event.repeat, el);
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                self.pointer = Some(position);
                self.send_pointer();
            }
            WindowEvent::CursorLeft { .. } => self.pointer = None,
            WindowEvent::MouseInput { state, button: b, .. } => {
                let id = match b {
                    MouseButton::Left => button::LEFT,
                    MouseButton::Right => button::RIGHT,
                    MouseButton::Middle => button::MIDDLE,
                    MouseButton::Back => button::BACK,
                    MouseButton::Forward => button::FORWARD,
                    MouseButton::Other(_) => return,
                };
                if state == ElementState::Pressed {
                    self.flush_pending_win();
                }
                // 창 크기나 원격 화면 크기가 바뀌면 포인터가 그대로여도 원격에서의 자리는 달라진다
                self.send_pointer();
                self.send_input(ClientMsg::MouseButton { button: id, down: state == ElementState::Pressed });
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let speed = self.opts.scroll_speed;
                let (dx, dy) = match delta {
                    // 마우스 휠: 한 칸 = 120
                    MouseScrollDelta::LineDelta(x, y) => (x as f64 * 120.0 * speed, y as f64 * 120.0 * speed),
                    // 트랙패드: 픽셀 단위 → 약 40pt 를 한 칸으로 (부드러운 스크롤)
                    MouseScrollDelta::PixelDelta(p) => {
                        let sf = self.window.as_ref().map(|w| w.scale_factor()).unwrap_or(1.0);
                        (p.x / sf * 3.0 * speed, p.y / sf * 3.0 * speed)
                    }
                };
                self.scroll_acc.0 += dx;
                self.scroll_acc.1 += dy;
                let ix = self.scroll_acc.0.trunc() as i32;
                let iy = self.scroll_acc.1.trunc() as i32;
                if ix != 0 || iy != 0 {
                    self.scroll_acc.0 -= ix as f64;
                    self.scroll_acc.1 -= iy as f64;
                    self.send_pointer();
                    // winit: +x = 내용이 오른쪽으로(왼쪽 스크롤) / Windows HWHEEL: +는 오른쪽 스크롤
                    self.send_input(ClientMsg::Wheel { dx: -ix, dy: iy });
                }
            }
            _ => {}
        }
    }

    fn user_event(&mut self, el: &ActiveEventLoop, event: NetEvent) {
        match event {
            NetEvent::Status(s) => {
                self.status = s;
            }
            NetEvent::Connected { host_name, width, height, monitor, monitor_count } => {
                let first = !self.connected;
                self.connected = true;
                self.host_name = host_name;
                self.frame = Some((width as u32, height as u32));
                self.monitor = (monitor, monitor_count);
                self.status.clear();
                self.fit_window_once(width as u32, height as u32);
                self.update_key_capture();
                self.log_state(format!("원격 화면 {width}x{height} (모니터 {}/{monitor_count})", monitor + 1));
                if first {
                    // 연결 직후 클립보드/Caps Lock 상태를 한 번 맞춤
                    self.caps = None;
                    #[cfg(any(target_os = "macos", windows))]
                    if self.focused {
                        self.sync_caps_lock();
                        self.sync_clipboard();
                    }
                }
                self.sent_pos = None;
                self.send_pointer();
            }
            NetEvent::Fatal(e) => {
                self.lost_connection();
                if self.opts.exit_on_fatal {
                    eprintln!("FATAL: {e}");
                    std::process::exit(2);
                }
                self.status = e;
            }
            NetEvent::Disconnected(reason) => {
                self.lost_connection();
                self.log_state(format!("연결 끊김: {reason}"));
                self.status = reason;
            }
            NetEvent::Video { seq, width, height, keyframe, data } => {
                self.frame = Some((width as u32, height as u32));
                #[allow(unused_mut)]
                let mut ok = true;
                #[cfg(target_os = "macos")]
                if let Some(Renderer::Vt(r)) = &mut self.renderer {
                    ok = r.submit(&data, keyframe).is_ok();
                }
                let _ = (&data, keyframe);
                // 흐름 제어: 디코더에 넣은 즉시 ACK
                self.send(ClientMsg::FrameAck { seq });
                if !ok {
                    self.request_keyframe();
                }
                self.count_frame();
            }
            NetEvent::SoftFrame { width, height } => {
                self.frame = Some((width as u32, height as u32));
                self.count_frame();
                if let Some(w) = &self.window {
                    w.request_redraw();
                }
            }
            NetEvent::CursorShape { id, width, height, hot_x, hot_y, rgba } => {
                match CustomCursor::from_rgba(rgba, width, height, hot_x, hot_y) {
                    Ok(src) => {
                        let c = el.create_custom_cursor(src);
                        if let Some(w) = &self.window {
                            w.set_cursor(c.clone());
                        }
                        self.cursors.insert(id, c);
                        // 호스트는 최근 CURSOR_CACHE_LIMIT 개의 id 만 다시 쓴다: 그보다 오래된 커서는 정리
                        let lim = miles_common::CURSOR_CACHE_LIMIT;
                        if self.cursors.len() > lim as usize * 2 {
                            self.cursors.retain(|&k, _| k <= id && k + lim > id);
                        }
                    }
                    Err(e) => log!("커서 모양 오류: {e}"),
                }
            }
            NetEvent::CursorSet { id } => {
                if let (Some(w), Some(c)) = (&self.window, self.cursors.get(&id)) {
                    w.set_cursor(c.clone());
                } else if let Some(w) = &self.window {
                    w.set_cursor(CursorIcon::Default);
                }
            }
            NetEvent::CursorVisible(v) => {
                if self.host_cursor_visible != v {
                    self.host_cursor_visible = v;
                    if let Some(w) = &self.window {
                        w.set_cursor_visible(v);
                    }
                }
            }
            NetEvent::Clipboard(text) => {
                self.clip.receive(text, Instant::now());
                #[cfg(any(target_os = "macos", windows))]
                self.sync_clipboard();
            }
            NetEvent::HostStatus(s) => {
                // 로그는 호스트가 보낸 그대로(대시보드가 읽음), 창 제목은 지금 언어로
                if !s.is_empty() {
                    self.log_state(format!("호스트: {s}"));
                }
                self.status = crate::i18n::host_status(&s);
            }
            #[cfg(windows)]
            NetEvent::LocalKey(k) => {
                self.on_raw_key(k, el);
                return;
            }
            NetEvent::Rtt(r) => {
                // 핑의 답이 올 때마다(2초) 화면 크기를 다시 본다: 창을 다른 모니터로 옮기거나 설정을 바꾸면 다음 핑에 실려 간다
                if let (Some(n), Some(screen)) = (&self.net, self.screen_size()) {
                    n.set_screen(screen);
                }
                self.rtt = Some(match self.rtt {
                    Some(old) => old * 0.6 + r * 0.4,
                    None => r,
                });
            }
        }
        self.update_title();
    }

    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        let now = Instant::now();
        let active = self.focused && self.connected;
        if now >= self.next_poll {
            self.next_poll = now + Duration::from_millis(300);
            #[cfg(target_os = "macos")]
            if active {
                self.sync_caps_lock();
            }
            #[cfg(any(target_os = "macos", windows))]
            self.sync_clipboard();
        }
        if active || self.clip.unfinished() {
            el.set_control_flow(ControlFlow::WaitUntil(self.next_poll));
        } else {
            el.set_control_flow(ControlFlow::Wait);
        }
    }
}
