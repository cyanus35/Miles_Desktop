//! DXGI Desktop Duplication 기반 화면 캡처.
//!
//! - 변경이 있을 때만 프레임을 받는다 (정지 화면이면 CPU/GPU 사용 0에 가까움)
//! - 변경 영역(dirty/move rect)을 누적해, 인코딩 시 바뀐 부분만 CPU로 읽어온다
//! - 마우스 커서는 영상에 합성하지 않고 모양/표시 여부만 따로 전달한다

use std::mem::size_of;

use miles_common::log;
use windows::core::Interface;
use windows::Win32::Foundation::{HMODULE, RECT};

use super::keep_drawing::KeepDrawing;
use super::turn::Turn;
use super::virtual_monitor;
use crate::convert::{self, Rect, I420};
use crate::size::Want;
use crate::types::{CaptureError, FrameEvent, IRect};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL, D3D_FEATURE_LEVEL_10_0, D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_11_0,
    D3D_FEATURE_LEVEL_11_1,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D, D3D11_BOX, D3D11_CPU_ACCESS_READ,
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ, D3D11_SDK_VERSION,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIAdapter, IDXGIAdapter1, IDXGIFactory1, IDXGIOutput1, IDXGIOutputDuplication, IDXGIResource,
    DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_INVALID_CALL, DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO,
    DXGI_OUTDUPL_MOVE_RECT, DXGI_OUTDUPL_POINTER_SHAPE_INFO,
};
use windows::Win32::Graphics::Gdi::{RedrawWindow, RDW_ALLCHILDREN, RDW_INVALIDATE};

#[derive(Clone)]
pub struct Monitor {
    pub adapter: IDXGIAdapter1,
    pub output: IDXGIOutput1,
    /// 가상 데스크톱 좌표계에서의 위치 (물리 픽셀)
    pub rect: IRect,
    pub name: String,
}

impl Monitor {
    /// `display` 에서 이 모니터를 가리키는 이름
    pub fn key(&self) -> String {
        self.name.clone()
    }
}

fn irect(r: RECT) -> IRect {
    IRect { left: r.left, top: r.top, right: r.right, bottom: r.bottom }
}

impl From<windows::core::Error> for CaptureError {
    fn from(e: windows::core::Error) -> Self {
        CaptureError::Other(e.to_string())
    }
}

/// 데스크톱에 연결된 모니터 목록. 주 모니터(0,0)가 먼저, 나머지는 왼쪽→오른쪽 순.
pub fn enumerate_monitors() -> Result<Vec<Monitor>, String> {
    enumerate().map_err(|e| e.to_string())
}

fn enumerate() -> windows::core::Result<Vec<Monitor>> {
    let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1()? };
    let mut list = Vec::new();
    let mut ai = 0;
    while let Ok(adapter) = unsafe { factory.EnumAdapters1(ai) } {
        let mut oi = 0;
        while let Ok(output) = unsafe { adapter.EnumOutputs(oi) } {
            if let Ok(desc) = unsafe { output.GetDesc() } {
                if desc.AttachedToDesktop.as_bool() {
                    if let Ok(o1) = output.cast::<IDXGIOutput1>() {
                        let end = desc.DeviceName.iter().position(|&c| c == 0).unwrap_or(desc.DeviceName.len());
                        let name = String::from_utf16_lossy(&desc.DeviceName[..end]);
                        list.push(Monitor { adapter: adapter.clone(), output: o1, rect: irect(desc.DesktopCoordinates), name });
                    }
                }
            }
            oi += 1;
        }
        ai += 1;
    }
    list.sort_by_key(|m| (!(m.rect.left == 0 && m.rect.top == 0), m.rect.left, m.rect.top));
    Ok(list)
}

/// 모든 모니터를 감싸는 가상 데스크톱 영역.
pub fn virtual_desktop(monitors: &[Monitor]) -> IRect {
    crate::types::bounding(monitors.iter().map(|m| m.rect))
}

pub struct PointerShape {
    /// DXGI_OUTDUPL_POINTER_SHAPE_TYPE (1=흑백, 2=컬러, 4=마스크 컬러)
    pub kind: u32,
    pub width: u32,
    pub height: u32,
    pub pitch: u32,
    pub hot_x: u32,
    pub hot_y: u32,
    pub data: Vec<u8>,
}

/// 그림은 그대로이거나 절반으로만 줄일 수 있다 (convert.rs)
pub const ANY_SIZE: bool = false;

/// 화면은 바뀌는 대로 오므로 (고주사율 모니터면 1초에 백 번 넘게) 보내는 쪽이 간격을 맞춘다
pub const PACED: bool = false;

/// 캡처 시작. 화면은 원본 크기로 받고, 보낼 그림에 옮길 때 줄인다
pub fn open(m: &Monitor, want: &Want) -> Result<Capturer, String> {
    let mut c = Capturer::new(m)?;
    let (w, h) = want.frame((c.width, c.height), ANY_SIZE);
    c.scale = if w * 2 <= c.width { 2 } else { 1 };
    c.picture = I420::new(w as usize, h as usize);
    c.draw_alone();
    Ok(c)
}

/// `adapter` 에서 쓸 Direct3D 장치
pub fn device(adapter: &IDXGIAdapter1) -> windows::core::Result<(ID3D11Device, ID3D11DeviceContext)> {
    let mut device: Option<ID3D11Device> = None;
    let mut ctx: Option<ID3D11DeviceContext> = None;
    let levels: [D3D_FEATURE_LEVEL; 4] =
        [D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_10_0];
    let adapter: IDXGIAdapter = adapter.cast()?;
    unsafe {
        D3D11CreateDevice(
            &adapter,
            D3D_DRIVER_TYPE_UNKNOWN,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            Some(&levels),
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut ctx),
        )?;
    }
    let device = device.ok_or_else(|| windows::core::Error::from_hresult(windows::Win32::Foundation::E_FAIL))?;
    let ctx = ctx.ok_or_else(|| windows::core::Error::from_hresult(windows::Win32::Foundation::E_FAIL))?;
    Ok((device, ctx))
}

pub struct Capturer {
    monitor: Monitor,
    /// 모니터가 없어졌는지와, 그래도 윈도우가 계속 그리게 하는 것
    gone: bool,
    keep: Option<KeepDrawing>,
    _device: ID3D11Device,
    ctx: ID3D11DeviceContext,
    dup: IDXGIOutputDuplication,
    latest: Option<ID3D11Texture2D>,
    staging: Option<ID3D11Texture2D>,
    /// 보이는 크기 (세로로 돌린 모니터는 돌린 뒤의 크기)
    pub width: u32,
    pub height: u32,
    /// 세로로 돌려 쓰는 모니터면 돌리는 방향과, 돌린 그림을 담는 곳
    turn: Turn,
    turned: Vec<u8>,
    full_dirty: bool,
    dirty: Vec<IRect>,
    /// 인코더에 넘길 그림과, 화면을 몇 분의 1 로 줄였는지
    picture: I420,
    scale: usize,
    move_buf: Vec<DXGI_OUTDUPL_MOVE_RECT>,
    rect_buf: Vec<RECT>,
    shape_buf: Vec<u8>,
}

impl Capturer {
    pub fn new(m: &Monitor) -> Result<Self, String> {
        Self::create(m).map_err(|e| e.to_string())
    }

    fn create(m: &Monitor) -> windows::core::Result<Self> {
        let (device, ctx) = device(&m.adapter)?;
        let dup = unsafe { m.output.DuplicateOutput(&device)? };
        let desc = unsafe { dup.GetDesc() };
        let turn = Turn::new(desc.Rotation);
        let (width, height) = match turn {
            Turn::None => (desc.ModeDesc.Width, desc.ModeDesc.Height),
            _ => (m.rect.width().max(0) as u32, m.rect.height().max(0) as u32),
        };
        Ok(Capturer {
            monitor: m.clone(),
            gone: false,
            keep: None,
            _device: device,
            ctx,
            dup,
            latest: None,
            staging: None,
            width,
            height,
            turn,
            turned: Vec::new(),
            full_dirty: true,
            dirty: Vec::new(),
            picture: I420::default(),
            scale: 1,
            move_buf: Vec::new(),
            rect_buf: Vec::new(),
            shape_buf: Vec::new(),
        })
    }

    /// 모니터가 없어지면 윈도우가 그리기를 멈추므로 계속 그리게 한다 (화면을 열 때와 그 뒤로 1초마다 부른다).
    /// 반환: 모니터가 없는데도 오고 있는 화면의 크기
    pub fn draw_alone(&mut self) -> Option<(u32, u32)> {
        let gone = virtual_monitor::gone(&self.monitor.name);
        if gone != self.gone {
            self.gone = gone;
            self.keep = None;
            if gone {
                match KeepDrawing::new(&self.monitor) {
                    Ok(k) => {
                        log!("모니터가 없지만 윈도우가 화면을 계속 그리게 했습니다");
                        self.keep = Some(k);
                    }
                    Err(e) => log!("모니터가 없어서 윈도우가 화면을 그리지 않습니다: {e}"),
                }
                // 지금 있는 그림은 모니터가 있을 때의 것이다
                self.latest = None;
            }
        }
        self.keep.as_ref()?;
        if !self.has_image() {
            // 바뀐 곳이 없으면 그림이 오지 않으므로 모든 창을 한 번 다시 그리게 한다
            let _ = unsafe { RedrawWindow(None, None, None, RDW_INVALIDATE | RDW_ALLCHILDREN) };
            return None;
        }
        Some((self.width, self.height))
    }

    pub fn has_image(&self) -> bool {
        self.latest.is_some()
    }

    pub fn has_dirty(&self) -> bool {
        self.latest.is_some() && (self.full_dirty || !self.dirty.is_empty())
    }

    /// 보낼 그림의 크기
    pub fn size(&self) -> (u32, u32) {
        (self.picture.width as u32, self.picture.height as u32)
    }

    /// 그 그림에 담긴 화면의 픽셀 수
    pub fn shown(&self) -> (u32, u32) {
        let (w, h) = self.size();
        (w * self.scale as u32, h * self.scale as u32)
    }

    /// 인코더에 넘길 그림. 바뀐 부분이 있으면 읽어서 옮긴다
    pub fn picture(&mut self) -> Result<&I420, String> {
        if self.has_dirty() {
            self.refresh()?;
        }
        Ok(&self.picture)
    }

    fn refresh(&mut self) -> Result<(), String> {
        let (full, rects, src) = self.plan_regions();
        self.full_dirty = false;
        self.dirty.clear();
        let scale = self.scale;
        let mut img = std::mem::take(&mut self.picture);
        let r = self.readback(full, &src, |data, pitch| {
            for r in &rects {
                convert::convert_rect(data, pitch, scale, &mut img, *r);
            }
        });
        self.picture = img;
        r
    }

    /// 변경 영역 → (화면 전체를 읽을지, 그림에서 고칠 곳, 화면에서 읽을 곳)
    fn plan_regions(&self) -> (bool, Vec<Rect>, Vec<IRect>) {
        let (fw, fh) = (self.picture.width, self.picture.height);
        let whole = (true, vec![Rect { x0: 0, y0: 0, x1: fw, y1: fh }], Vec::new());
        if self.full_dirty {
            return whole;
        }
        let rects = self.dirty.iter();
        let rects = rects.filter_map(|r| Rect::from_source(r.left, r.top, r.right, r.bottom, self.scale, fw, fh));
        let rects = convert::merge_rects(rects.collect());
        let total: usize = rects.iter().map(|r| r.area()).sum();
        if total * 10 > fw * fh * 6 {
            return whole;
        }
        let s = self.scale as i32;
        let src = rects.iter().map(|r| IRect {
            left: r.x0 as i32 * s,
            top: r.y0 as i32 * s,
            right: (r.x1 as i32 * s).min(self.width as i32),
            bottom: (r.y1 as i32 * s).min(self.height as i32),
        });
        let src = src.collect();
        (false, rects, src)
    }

    /// 다음 화면 변경을 최대 `timeout_ms` 동안 기다린다. 변경이 없으면 `Ok(None)`.
    pub fn acquire(&mut self, timeout_ms: u32) -> Result<Option<FrameEvent>, CaptureError> {
        let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut res: Option<IDXGIResource> = None;
        if let Err(e) = unsafe { self.dup.AcquireNextFrame(timeout_ms, &mut info, &mut res) } {
            let code = e.code();
            if code == DXGI_ERROR_WAIT_TIMEOUT {
                return Ok(None);
            }
            if code == DXGI_ERROR_ACCESS_LOST || code == DXGI_ERROR_INVALID_CALL {
                return Err(CaptureError::AccessLost);
            }
            return Err(e.into());
        }
        let result = self.process_frame(&info, res);
        unsafe {
            let _ = self.dup.ReleaseFrame();
        }
        result.map(Some)
    }

    fn process_frame(
        &mut self,
        info: &DXGI_OUTDUPL_FRAME_INFO,
        res: Option<IDXGIResource>,
    ) -> Result<FrameEvent, CaptureError> {
        let mut ev = FrameEvent::default();
        if info.LastPresentTime != 0 {
            if let Some(res) = res {
                let tex: ID3D11Texture2D = res.cast()?;
                self.ensure_textures(&tex)?;
                unsafe { self.ctx.CopyResource(self.latest.as_ref().unwrap(), &tex) };
                self.collect_dirty(info.TotalMetadataBufferSize)?;
                ev.updates = info.AccumulatedFrames.max(1);
            }
        }
        if info.LastMouseUpdateTime != 0 {
            let p = info.PointerPosition;
            ev.pointer = Some((p.Position.x, p.Position.y, p.Visible.as_bool()));
        }
        if info.PointerShapeBufferSize > 0 {
            self.shape_buf.resize(info.PointerShapeBufferSize as usize, 0);
            let mut required = 0u32;
            let mut si = DXGI_OUTDUPL_POINTER_SHAPE_INFO::default();
            let ok = unsafe {
                self.dup.GetFramePointerShape(
                    self.shape_buf.len() as u32,
                    self.shape_buf.as_mut_ptr().cast(),
                    &mut required,
                    &mut si,
                )
            };
            if ok.is_ok() {
                let n = (required as usize).min(self.shape_buf.len());
                ev.shape = super::pointer::to_rgba(&PointerShape {
                    kind: si.Type,
                    width: si.Width,
                    height: si.Height,
                    pitch: si.Pitch,
                    hot_x: si.HotSpot.x.max(0) as u32,
                    hot_y: si.HotSpot.y.max(0) as u32,
                    data: self.shape_buf[..n].to_vec(),
                });
            }
        }
        Ok(ev)
    }

    fn ensure_textures(&mut self, src: &ID3D11Texture2D) -> windows::core::Result<()> {
        let mut sd = D3D11_TEXTURE2D_DESC::default();
        unsafe { src.GetDesc(&mut sd) };
        if let Some(latest) = &self.latest {
            let mut ld = D3D11_TEXTURE2D_DESC::default();
            unsafe { latest.GetDesc(&mut ld) };
            if ld.Width == sd.Width && ld.Height == sd.Height && ld.Format == sd.Format {
                return Ok(());
            }
        }
        let base = D3D11_TEXTURE2D_DESC {
            Width: sd.Width,
            Height: sd.Height,
            MipLevels: 1,
            ArraySize: 1,
            Format: sd.Format,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: 0,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let staging_desc = D3D11_TEXTURE2D_DESC {
            Usage: D3D11_USAGE_STAGING,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            ..base
        };
        let mut latest = None;
        let mut staging = None;
        unsafe {
            self._device.CreateTexture2D(&base, None, Some(&mut latest))?;
            self._device.CreateTexture2D(&staging_desc, None, Some(&mut staging))?;
        }
        self.latest = latest;
        self.staging = staging;
        let shown = (self.width, self.height);
        if (sd.Width, sd.Height) == shown && self.turn.size(sd.Width, sd.Height) != shown {
            self.turn = Turn::None; // 이미 보이는 방향으로 왔다
        }
        (self.width, self.height) = self.turn.size(sd.Width, sd.Height);
        self.full_dirty = true;
        self.dirty.clear();
        Ok(())
    }

    /// 받은 그림의 크기 (돌리기 전)
    fn source_size(&self) -> (u32, u32) {
        self.turn.size(self.width, self.height)
    }

    fn collect_dirty(&mut self, total: u32) -> windows::core::Result<()> {
        if self.full_dirty {
            return Ok(());
        }
        if total == 0 {
            self.full_dirty = true;
            return Ok(());
        }
        let total = total as usize;
        // move rect: 이동된 목적지 영역을 변경 영역으로 취급
        self.move_buf.resize(total / size_of::<DXGI_OUTDUPL_MOVE_RECT>() + 1, DXGI_OUTDUPL_MOVE_RECT::default());
        let mut used = 0u32;
        unsafe {
            self.dup.GetFrameMoveRects(
                (self.move_buf.len() * size_of::<DXGI_OUTDUPL_MOVE_RECT>()) as u32,
                self.move_buf.as_mut_ptr(),
                &mut used,
            )?;
        }
        let n_moves = used as usize / size_of::<DXGI_OUTDUPL_MOVE_RECT>();
        let (sw, sh) = self.source_size();
        let turn = self.turn;
        self.dirty.extend(self.move_buf[..n_moves].iter().map(|m| turn.to_shown(irect(m.DestinationRect), sw, sh)));
        self.rect_buf.resize(total / size_of::<RECT>() + 1, RECT::default());
        let mut used = 0u32;
        unsafe {
            self.dup.GetFrameDirtyRects(
                (self.rect_buf.len() * size_of::<RECT>()) as u32,
                self.rect_buf.as_mut_ptr(),
                &mut used,
            )?;
        }
        let n_rects = used as usize / size_of::<RECT>();
        self.dirty.extend(self.rect_buf[..n_rects].iter().map(|r| turn.to_shown(irect(*r), sw, sh)));
        if self.dirty.len() > 96 {
            self.full_dirty = true;
            self.dirty.clear();
        }
        Ok(())
    }

    /// 지정한 영역만 GPU→CPU로 복사한 뒤 BGRA 이미지로 `f` 호출. 영역과 이미지는 보이는 방향이다.
    pub fn readback<R>(
        &mut self,
        full: bool,
        regions: &[IRect],
        f: impl FnOnce(&[u8], usize) -> R,
    ) -> Result<R, String> {
        self.read(full, regions, f).map_err(|e| e.to_string())
    }

    fn read<R>(&mut self, full: bool, regions: &[IRect], f: impl FnOnce(&[u8], usize) -> R) -> windows::core::Result<R> {
        let (sw, sh) = self.source_size();
        let (turn, width, height) = (self.turn, self.width, self.height);
        let latest = self.latest.as_ref().expect("latest texture");
        let staging = self.staging.as_ref().expect("staging texture");
        unsafe {
            if full {
                self.ctx.CopyResource(staging, latest);
            } else {
                for r in regions.iter().map(|r| turn.to_source(*r, sw, sh)) {
                    let b = D3D11_BOX {
                        left: r.left as u32,
                        top: r.top as u32,
                        front: 0,
                        right: r.right as u32,
                        bottom: r.bottom as u32,
                        back: 1,
                    };
                    self.ctx.CopySubresourceRegion(staging, 0, r.left as u32, r.top as u32, 0, latest, 0, Some(&b));
                }
            }
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            self.ctx.Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
            let pitch = mapped.RowPitch as usize;
            let data = std::slice::from_raw_parts(mapped.pData as *const u8, pitch * sh as usize);
            let r = if turn == Turn::None {
                f(data, pitch)
            } else {
                let whole = [IRect { left: 0, top: 0, right: width as i32, bottom: height as i32 }];
                self.turned.resize((width * height * 4) as usize, 0);
                for r in if full { &whole } else { regions } {
                    turn.copy(data, pitch, sw, sh, &mut self.turned, *r);
                }
                f(&self.turned, width as usize * 4)
            };
            self.ctx.Unmap(staging, 0);
            Ok(r)
        }
    }
}
