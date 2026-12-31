//! Screen capture of the primary monitor with DXGI desktop duplication, which reports the rectangles that changed and
//! the ones that moved, so only those are copied off the GPU and only those reach the encoder.
//!
//! Desktop duplication rather than Windows.Graphics.Capture: it gives dirty and move rectangles on every Windows 10
//! release this app supports (Graphics.Capture only from Windows 11 24H2), needs no capture border or consent, and on an
//! integrated GPU such as the Intel HD 520 the staging texture lives in shared memory, so mapping it costs no copy.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::Duration;

use windows::Win32::Foundation::{E_ACCESSDENIED, HMODULE, RECT};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_10_0, D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_11_0};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BOX, D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_SDK_VERSION,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING, D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_MODE_ROTATION_IDENTITY, DXGI_MODE_ROTATION_UNSPECIFIED, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_NOT_CURRENTLY_AVAILABLE, DXGI_ERROR_NOT_FOUND, DXGI_ERROR_SESSION_DISCONNECTED,
    DXGI_ERROR_UNSUPPORTED, DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO, DXGI_OUTDUPL_MOVE_RECT, IDXGIAdapter1, IDXGIFactory1, IDXGIOutput,
    IDXGIOutput1, IDXGIOutput5, IDXGIOutputDuplication, IDXGIResource,
};
use windows::Win32::Graphics::Gdi::HMONITOR;
use windows::core::Interface;

use super::display::{self, PhysicalPixels, pixel_rect};
use super::frame_pool::SourceFrame;
use super::geometry::PixelRect;

/// How long one wait for a new frame lasts; also the longest a stop request waits for the capture thread.
const FRAME_WAIT_MS: u32 = 100;
/// The pause before duplication is tried again after Windows took it away (a full-screen game, a mode change, the
/// secure desktop of an administrator prompt or the lock screen).
const REOPEN_PAUSE: Duration = Duration::from_millis(250);

#[derive(Debug, thiserror::Error)]
pub enum CaptureError {
    #[error(transparent)]
    Display(#[from] display::DisplayError),
    #[error("no graphics adapter shows the primary display")]
    NoOutput,
    #[error("the primary display is rotated; only displays in their normal orientation can be shared")]
    Rotated,
    #[error("Windows shows a secure screen (sign-in or an administrator prompt) that cannot be captured")]
    SecureDesktop,
    #[error("too many apps capture the screen at once; close one and try again")]
    Busy,
    #[error("this computer's graphics driver does not offer desktop duplication")]
    Unsupported,
    #[error("Windows took the screen away from the capture")]
    Lost,
    #[error("screen capture failed: {0}")]
    Graphics(#[from] windows::core::Error),
    #[error("the capture thread could not start: {0}")]
    Thread(#[from] std::io::Error),
}

impl CaptureError {
    /// Whether the same capture can resume by opening the duplication again a little later.
    fn is_temporary(&self) -> bool {
        matches!(self, CaptureError::Lost | CaptureError::SecureDesktop | CaptureError::Busy)
    }
}

fn graphics_error(error: windows::core::Error) -> CaptureError {
    match error.code() {
        code if code == DXGI_ERROR_ACCESS_LOST || code == DXGI_ERROR_SESSION_DISCONNECTED => CaptureError::Lost,
        code if code == E_ACCESSDENIED => CaptureError::SecureDesktop,
        code if code == DXGI_ERROR_NOT_CURRENTLY_AVAILABLE => CaptureError::Busy,
        code if code == DXGI_ERROR_UNSUPPORTED => CaptureError::Unsupported,
        _ => CaptureError::Graphics(error),
    }
}

/// A running capture; frames arrive on its own thread until it is dropped.
pub struct Capture {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Capture {
    /// Opens duplication of the primary monitor and calls `on_frame` with every frame that changed (the whole frame
    /// after each (re)opening), borrowed for the duration of the call. Fails at once when the duplication cannot be
    /// opened; later interruptions are bridged by opening it again.
    pub fn start(on_frame: impl FnMut(&SourceFrame<'_>) + Send + 'static) -> Result<Self, CaptureError> {
        let stop = Arc::new(AtomicBool::new(false));
        let (opened_tx, opened_rx) = mpsc::sync_channel(1);
        let thread_stop = Arc::clone(&stop);
        let thread = std::thread::Builder::new()
            .name("agenthub-capture".into())
            .spawn(move || capture_thread(&thread_stop, opened_tx, on_frame))?;
        let capture = Self { stop, thread: Some(thread) };
        match opened_rx.recv() {
            Ok(Ok(())) => Ok(capture),
            Ok(Err(error)) => Err(error),
            Err(mpsc::RecvError) => Err(CaptureError::Lost),
        }
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            // A panic on the capture thread has already been reported by the panic hook; nothing is left to clean up.
            let _ = thread.join();
        }
    }
}

fn capture_thread(
    stop: &AtomicBool,
    opened: mpsc::SyncSender<Result<(), CaptureError>>,
    mut on_frame: impl FnMut(&SourceFrame<'_>),
) {
    let first = Duplication::open_primary();
    let mut duplication = match first {
        Ok(duplication) => duplication,
        Err(error) => {
            let _ = opened.send(Err(error));
            return;
        }
    };
    // The receiver waits in `Capture::start`; it can only be gone if that thread panicked.
    let _ = opened.send(Ok(()));
    while !stop.load(Ordering::Relaxed) {
        if let Err(error) = duplication.next_frame(&mut on_frame) {
            drop(duplication);
            if !error.is_temporary() {
                // A driver error that is not one of the documented interruptions: start over from a new device,
                // which is how Windows expects clients to handle device removal.
                std::thread::sleep(REOPEN_PAUSE);
            }
            match reopen(stop) {
                Some(reopened) => duplication = reopened,
                None => return,
            }
        }
    }
}

/// Opens the duplication again, pausing between tries, until it works or `stop` is set.
fn reopen(stop: &AtomicBool) -> Option<Duplication> {
    while !stop.load(Ordering::Relaxed) {
        std::thread::sleep(REOPEN_PAUSE);
        if let Ok(duplication) = Duplication::open_primary() {
            return Some(duplication);
        }
    }
    None
}

/// The DXGI output that shows `monitor`, with the adapter it belongs to: on laptops with two GPUs only the one driving
/// the display can duplicate it.
fn find_output(monitor: HMONITOR) -> Result<(IDXGIAdapter1, IDXGIOutput), CaptureError> {
    // SAFETY: COM calls on owned interfaces; the loops end at DXGI_ERROR_NOT_FOUND.
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
        for adapter_index in 0.. {
            let adapter = match factory.EnumAdapters1(adapter_index) {
                Ok(adapter) => adapter,
                Err(error) if error.code() == DXGI_ERROR_NOT_FOUND => break,
                Err(error) => return Err(error.into()),
            };
            for output_index in 0.. {
                let output = match adapter.EnumOutputs(output_index) {
                    Ok(output) => output,
                    Err(error) if error.code() == DXGI_ERROR_NOT_FOUND => break,
                    Err(error) => return Err(error.into()),
                };
                if output.GetDesc()?.Monitor == monitor {
                    return Ok((adapter, output));
                }
            }
        }
    }
    Err(CaptureError::NoOutput)
}

fn create_device(adapter: &IDXGIAdapter1) -> Result<(ID3D11Device, ID3D11DeviceContext), CaptureError> {
    let levels = [D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_10_0];
    let (mut device, mut context) = (None, None);
    // SAFETY: out-parameters are valid locals; a driver type of UNKNOWN is required when an adapter is given.
    unsafe {
        D3D11CreateDevice(
            adapter,
            D3D_DRIVER_TYPE_UNKNOWN,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            Some(&levels),
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )?;
    }
    match (device, context) {
        (Some(device), Some(context)) => Ok((device, context)),
        _ => Err(CaptureError::Unsupported),
    }
}

/// Duplication in BGRA even when the desktop runs in HDR or another format (`DuplicateOutput1`, Windows 10 1703+), with
/// the older call as a fallback for drivers that lack it.
fn duplicate(output: &IDXGIOutput, device: &ID3D11Device) -> Result<IDXGIOutputDuplication, CaptureError> {
    // SAFETY: COM calls on owned interfaces.
    unsafe {
        if let Ok(output5) = output.cast::<IDXGIOutput5>() {
            return output5.DuplicateOutput1(device, 0, &[DXGI_FORMAT_B8G8R8A8_UNORM]).map_err(graphics_error);
        }
        output.cast::<IDXGIOutput1>()?.DuplicateOutput(device).map_err(graphics_error)
    }
}

fn create_staging(device: &ID3D11Device, width: u32, height: u32) -> Result<ID3D11Texture2D, CaptureError> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_STAGING,
        BindFlags: 0,
        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
        MiscFlags: 0,
    };
    let mut staging = None;
    // SAFETY: `desc` describes a valid staging texture; the out-parameter is a local.
    unsafe { device.CreateTexture2D(&desc, None, Some(&mut staging))? };
    staging.ok_or(CaptureError::Unsupported)
}

/// An open duplication with a staging texture that always holds the whole last frame: only changed rectangles are
/// copied into it, and the encoder reads it in place.
struct Duplication {
    context: ID3D11DeviceContext,
    duplication: IDXGIOutputDuplication,
    staging: ID3D11Texture2D,
    width: u32,
    height: u32,
    holds_whole_frame: bool,
    dirty: Vec<RECT>,
    moves: Vec<DXGI_OUTDUPL_MOVE_RECT>,
    changed: Vec<PixelRect>,
}

impl Duplication {
    fn open_primary() -> Result<Self, CaptureError> {
        let monitor = {
            let _pixels = PhysicalPixels::enter();
            display::primary_monitor()?
        };
        let (adapter, output) = find_output(monitor.handle)?;
        let (device, context) = create_device(&adapter)?;
        let duplication = duplicate(&output, &device)?;
        // SAFETY: plain query on an owned interface.
        let desc = unsafe { duplication.GetDesc() };
        if desc.Rotation != DXGI_MODE_ROTATION_IDENTITY && desc.Rotation != DXGI_MODE_ROTATION_UNSPECIFIED {
            return Err(CaptureError::Rotated);
        }
        let (width, height) = (desc.ModeDesc.Width, desc.ModeDesc.Height);
        let staging = create_staging(&device, width, height)?;
        Ok(Self {
            context,
            duplication,
            staging,
            width,
            height,
            holds_whole_frame: false,
            dirty: Vec::new(),
            moves: Vec::new(),
            changed: Vec::new(),
        })
    }

    fn bounds(&self) -> PixelRect {
        PixelRect { left: 0, top: 0, right: self.width as i32, bottom: self.height as i32 }
    }

    /// Waits up to [`FRAME_WAIT_MS`] for a new frame and hands it to `on_frame` when its picture changed.
    fn next_frame(&mut self, on_frame: &mut impl FnMut(&SourceFrame<'_>)) -> Result<(), CaptureError> {
        let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut resource: Option<IDXGIResource> = None;
        // SAFETY: out-parameters are valid locals.
        match unsafe { self.duplication.AcquireNextFrame(FRAME_WAIT_MS, &mut info, &mut resource) } {
            Ok(()) => {}
            Err(error) if error.code() == DXGI_ERROR_WAIT_TIMEOUT => return Ok(()),
            Err(error) => return Err(graphics_error(error)),
        }
        let copied = self.copy_changes(&info, resource);
        // SAFETY: a frame was acquired above. `copy_changes` mapped the staging texture, which waited for the GPU copy,
        // so the desktop image may be handed back before the frame is delivered.
        let released = unsafe { self.duplication.ReleaseFrame() }.map_err(graphics_error);
        if let Ok(Some(mapped)) = &copied {
            self.deliver(mapped, on_frame);
        }
        copied?;
        released
    }

    /// Copies what changed into the staging texture and maps it, or `None` when only the mouse pointer moved.
    fn copy_changes(&mut self, info: &DXGI_OUTDUPL_FRAME_INFO, resource: Option<IDXGIResource>) -> Result<Option<D3D11_MAPPED_SUBRESOURCE>, CaptureError> {
        if info.LastPresentTime == 0 {
            return Ok(None);
        }
        let texture: ID3D11Texture2D = resource.ok_or(CaptureError::Lost)?.cast()?;
        self.read_changed_rects(info.TotalMetadataBufferSize)?;
        if self.changed.is_empty() {
            return Ok(None);
        }
        self.copy_rects(&texture);
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        // SAFETY: the staging texture was created with CPU read access; `mapped` is a valid out-parameter.
        unsafe { self.context.Map(&self.staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))? };
        Ok(Some(mapped))
    }

    /// Fills `self.changed` with the frame's dirty rectangles and the destinations of its moved ones; the whole frame
    /// when the staging texture does not hold a complete picture yet.
    fn read_changed_rects(&mut self, metadata_bytes: u32) -> Result<(), CaptureError> {
        self.changed.clear();
        if !self.holds_whole_frame {
            self.changed.push(self.bounds());
            return Ok(());
        }
        let bytes = metadata_bytes as usize;
        self.moves.resize(bytes / size_of::<DXGI_OUTDUPL_MOVE_RECT>(), DXGI_OUTDUPL_MOVE_RECT::default());
        self.dirty.resize(bytes / size_of::<RECT>(), RECT::default());
        let (mut move_bytes, mut dirty_bytes) = (0u32, 0u32);
        // SAFETY: each buffer is as large as the size passed with it; Windows writes at most that much.
        unsafe {
            self.duplication.GetFrameMoveRects(byte_len(&self.moves), self.moves.as_mut_ptr(), &mut move_bytes).map_err(graphics_error)?;
            self.duplication.GetFrameDirtyRects(byte_len(&self.dirty), self.dirty.as_mut_ptr(), &mut dirty_bytes).map_err(graphics_error)?;
        }
        self.moves.truncate(move_bytes as usize / size_of::<DXGI_OUTDUPL_MOVE_RECT>());
        self.dirty.truncate(dirty_bytes as usize / size_of::<RECT>());
        let bounds = self.bounds();
        let moved = self.moves.iter().map(|m| m.DestinationRect);
        let rects = self.dirty.iter().copied().chain(moved).filter_map(|r| pixel_rect(r).clipped_to(bounds));
        self.changed.extend(rects);
        Ok(())
    }

    fn copy_rects(&mut self, texture: &ID3D11Texture2D) {
        for rect in &self.changed {
            let area = D3D11_BOX { left: rect.left as u32, top: rect.top as u32, front: 0, right: rect.right as u32, bottom: rect.bottom as u32, back: 1 };
            // SAFETY: both textures have the frame's size and format, and `area` lies inside them (clipped to bounds).
            unsafe { self.context.CopySubresourceRegion(&self.staging, 0, area.left, area.top, 0, texture, 0, Some(&area)) };
        }
        self.holds_whole_frame = true;
    }

    fn deliver(&self, mapped: &D3D11_MAPPED_SUBRESOURCE, on_frame: &mut impl FnMut(&SourceFrame<'_>)) {
        let stride = mapped.RowPitch as usize;
        // SAFETY: the texture stays mapped until `Unmap` below; a mapped 2-D texture spans RowPitch × height bytes.
        let bgra = unsafe { std::slice::from_raw_parts(mapped.pData.cast::<u8>(), stride * self.height as usize) };
        on_frame(&SourceFrame { width: self.width, height: self.height, stride, bgra, changed: &self.changed });
        // SAFETY: mapped in `copy_changes`; `bgra` is no longer used.
        unsafe { self.context.Unmap(&self.staging, 0) };
    }
}

fn byte_len<T>(items: &[T]) -> u32 {
    // Metadata buffers are sized from a u32 byte count, so this cannot overflow.
    (size_of_val(items)) as u32
}
