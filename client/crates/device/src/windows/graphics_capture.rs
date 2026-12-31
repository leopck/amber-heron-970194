//! Windows.Graphics.Capture of the primary monitor, for where Windows refuses desktop duplication (virtual machines with
//! a display-only adapter, Remote Desktop sessions). The compositor hands over whole frames only when something changed;
//! it names no changed rectangles before Windows 11 24H2, so each frame is reported as changed everywhere and the encoder
//! finds the tiles that differ. On Windows 10 the capture draws a yellow border around the screen, which only Windows 11
//! lets an app turn off.

use std::sync::mpsc;
use std::time::Duration;

use windows::Foundation::TypedEventHandler;
use windows::Graphics::Capture::{
    Direct3D11CaptureFrame, Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession,
};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE, D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION, D3D11CreateDevice, ID3D11Device,
    ID3D11DeviceContext, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::System::WinRT::Direct3D11::{
    CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::core::{IInspectable, Interface};

use super::capture::{CaptureError, FrameSource, Staging, failed};
use super::display::{self, PhysicalPixels};
use super::frame_pool::SourceFrame;
use super::geometry::PixelRect;
use crate::platform::CaptureMethod;

/// How long one wait for a new frame lasts; also the longest a stop request waits for the capture thread.
const FRAME_WAIT: Duration = Duration::from_millis(100);
/// Frames the pool holds: one being filled by the compositor while this side copies the other.
const POOL_FRAMES: i32 = 2;

/// A Direct3D device on the GPU, or in software (WARP) on machines without one.
fn create_device() -> Result<(ID3D11Device, ID3D11DeviceContext), CaptureError> {
    let create = |driver: D3D_DRIVER_TYPE| {
        let (mut device, mut context) = (None, None);
        // SAFETY: out-parameters are valid locals; no adapter is given, so the driver type chooses.
        unsafe {
            D3D11CreateDevice(
                None,
                driver,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
        }
        .map(|()| device.zip(context))
    };
    let created = create(D3D_DRIVER_TYPE_HARDWARE)
        .or_else(|_| create(D3D_DRIVER_TYPE_WARP))
        .map_err(failed("D3D11CreateDevice"))?;
    created.ok_or(CaptureError::Lost)
}

fn winrt_device(device: &ID3D11Device) -> Result<IDirect3DDevice, CaptureError> {
    let dxgi: IDXGIDevice = device.cast().map_err(failed("IDXGIDevice"))?;
    // SAFETY: wraps a valid DXGI device for WinRT.
    let inspectable: IInspectable = unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi) }
        .map_err(failed("CreateDirect3D11DeviceFromDXGIDevice"))?;
    inspectable.cast().map_err(failed("IDirect3DDevice"))
}

fn primary_item() -> Result<GraphicsCaptureItem, CaptureError> {
    let monitor = {
        let _pixels = PhysicalPixels::enter();
        display::primary_monitor()?
    };
    let interop = windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()
        .map_err(failed("GraphicsCaptureItem factory"))?;
    // SAFETY: the monitor handle was just read from Windows.
    unsafe { interop.CreateForMonitor(monitor.handle) }.map_err(failed("CreateForMonitor"))
}

/// A running Windows.Graphics.Capture session with its staging texture.
pub(super) struct GraphicsCapture {
    pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    arrival_token: i64,
    arrived: mpsc::Receiver<()>,
    staging: Staging,
    whole: [PixelRect; 1],
}

impl GraphicsCapture {
    pub fn open_primary() -> Result<Self, CaptureError> {
        if !GraphicsCaptureSession::IsSupported()
            .map_err(failed("GraphicsCaptureSession::IsSupported"))?
        {
            return Err(CaptureError::GraphicsCaptureMissing);
        }
        let item = primary_item()?;
        let size = item.Size().map_err(failed("GraphicsCaptureItem::Size"))?;
        let (device, context) = create_device()?;
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
            &winrt_device(&device)?,
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            POOL_FRAMES,
            size,
        )
        .map_err(failed("Direct3D11CaptureFramePool::CreateFreeThreaded"))?;
        let (signal, arrived) = mpsc::sync_channel(1);
        let handler =
            TypedEventHandler::<Direct3D11CaptureFramePool, IInspectable>::new(move |_, _| {
                // One pending signal is enough: the waiting side takes the newest frame anyway.
                let _ = signal.try_send(());
                Ok(())
            });
        let arrival_token = pool
            .FrameArrived(&handler)
            .map_err(failed("FrameArrived"))?;
        let session = pool
            .CreateCaptureSession(&item)
            .map_err(failed("CreateCaptureSession"))?;
        // Both are optional: the pointer is drawn by the viewer itself, and only Windows 11 can drop the border.
        let _ = session.SetIsCursorCaptureEnabled(false);
        let _ = session.SetIsBorderRequired(false);
        session.StartCapture().map_err(failed("StartCapture"))?;
        let staging = Staging::new(&device, context, size.Width as u32, size.Height as u32)?;
        let whole = [staging.bounds()];
        Ok(Self {
            pool,
            session,
            arrival_token,
            arrived,
            staging,
            whole,
        })
    }

    /// The newest frame the pool holds, dropping older ones; `None` when there is none.
    fn newest_frame(&self) -> Result<Option<Direct3D11CaptureFrame>, CaptureError> {
        let mut newest = None;
        loop {
            match self.pool.TryGetNextFrame() {
                Ok(frame) => newest = Some(frame),
                // An empty pool answers with a null frame, which arrives here as an error without a failure code.
                Err(error) if error.code().is_ok() => return Ok(newest),
                Err(error) => return Err(failed("TryGetNextFrame")(error)),
            }
        }
    }
}

impl FrameSource for GraphicsCapture {
    fn next_frame(
        &mut self,
        on_frame: &mut dyn FnMut(&SourceFrame<'_>),
    ) -> Result<(), CaptureError> {
        match self.arrived.recv_timeout(FRAME_WAIT) {
            Ok(()) => {}
            Err(mpsc::RecvTimeoutError::Timeout) => return Ok(()),
            Err(mpsc::RecvTimeoutError::Disconnected) => return Err(CaptureError::Lost),
        }
        let Some(frame) = self.newest_frame()? else {
            return Ok(());
        };
        let size = frame.ContentSize().map_err(failed("ContentSize"))?;
        if (size.Width as u32, size.Height as u32) != (self.staging.width, self.staging.height) {
            // The display changed its resolution: start over with buffers of the new size.
            return Err(CaptureError::Lost);
        }
        let access: IDirect3DDxgiInterfaceAccess = frame
            .Surface()
            .map_err(failed("Surface"))?
            .cast()
            .map_err(failed("IDirect3DDxgiInterfaceAccess"))?;
        // SAFETY: the surface of a capture frame is a Direct3D 11 texture of the pool's size and format.
        let texture: ID3D11Texture2D =
            unsafe { access.GetInterface() }.map_err(failed("GetInterface"))?;
        self.staging.copy_rects(&texture, &self.whole);
        let mapped = self.staging.map()?;
        // The compositor may reuse the frame's buffer once it is closed; the copy into staging is complete after Map.
        let _ = frame.Close();
        mapped.deliver(&self.whole, on_frame);
        Ok(())
    }

    fn method(&self) -> CaptureMethod {
        CaptureMethod::GraphicsCapture
    }
}

impl Drop for GraphicsCapture {
    fn drop(&mut self) {
        // Closing ends the session and frees the pool's buffers now rather than when WinRT collects them; failures
        // leave nothing else to clean up.
        let _ = self.pool.RemoveFrameArrived(self.arrival_token);
        let _ = self.session.Close();
        let _ = self.pool.Close();
    }
}
