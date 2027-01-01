//! 모니터가 없어져도 윈도우가 화면을 계속 그리게 한다.
//!
//! 마지막 모니터가 꺼지거나 빠지면 윈도우는 그 해상도를 남겨 두고 그리기만 멈춘다. 이때 다른 캡처 기능
//! (Windows.Graphics.Capture)으로 그 화면을 보고 있으면 계속 그리고, 우리가 쓰는 Desktop Duplication 에도
//! 그림이 온다. 그쪽으로 오는 그림은 쓰지 않고 돌려준다.

use windows::core::{factory, Interface, Ref, Result};
use windows::Foundation::TypedEventHandler;
use windows::Graphics::Capture::{Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Win32::Foundation::POINT;
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::Graphics::Gdi::{MonitorFromPoint, MONITOR_DEFAULTTOPRIMARY};
use windows::Win32::System::WinRT::Direct3D11::CreateDirect3D11DeviceFromDXGIDevice;
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;

use super::capture::{device, Monitor};

/// 살아 있는 동안 윈도우가 이 모니터의 화면을 그린다
pub struct KeepDrawing {
    pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
}

impl KeepDrawing {
    pub fn new(m: &Monitor) -> Result<KeepDrawing> {
        let interop = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
        // 그림은 다른 스레드로 오므로 장치를 따로 쓴다
        let dxgi: IDXGIDevice = device(&m.adapter)?.0.cast()?;
        let corner = POINT { x: m.rect.left, y: m.rect.top };
        let (item, device): (GraphicsCaptureItem, IDirect3DDevice) = unsafe {
            let item = interop.CreateForMonitor(MonitorFromPoint(corner, MONITOR_DEFAULTTOPRIMARY))?;
            (item, CreateDirect3D11DeviceFromDXGIDevice(&dxgi)?.cast()?)
        };
        let format = DirectXPixelFormat::B8G8R8A8UIntNormalized;
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(&device, format, 2, item.Size()?)?;
        // 받은 그림을 돌려주지 않으면 다음 그림이 오지 않는다
        pool.FrameArrived(&TypedEventHandler::new(|pool: Ref<Direct3D11CaptureFramePool>, _| {
            while let Ok(frame) = pool.ok()?.TryGetNextFrame() {
                frame.Close()?;
            }
            Ok(())
        }))?;
        let session = pool.CreateCaptureSession(&item)?;
        // 화면 둘레에 노란 테두리를 그리지 않는다 (윈도우 10 에서는 끌 수 없다)
        let _ = session.SetIsBorderRequired(false);
        let _ = session.SetIsCursorCaptureEnabled(false);
        session.StartCapture()?;
        Ok(KeepDrawing { pool, session })
    }
}

impl Drop for KeepDrawing {
    fn drop(&mut self) {
        let _ = self.session.Close();
        let _ = self.pool.Close();
    }
}
