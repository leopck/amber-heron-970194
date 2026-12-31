//! DXGI desktop duplication of the primary monitor: Windows reports the rectangles that changed and the ones that moved,
//! so only those are copied into the staging texture. On an integrated GPU such as the Intel HD 520 that texture lives
//! in shared memory, so mapping it costs no further copy.

use windows::Win32::Foundation::{HMODULE, RECT};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_10_0, D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_11_0,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION, D3D11CreateDevice, ID3D11Device,
    ID3D11DeviceContext, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_MODE_ROTATION_IDENTITY, DXGI_MODE_ROTATION_UNSPECIFIED,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_ERROR_NOT_FOUND, DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO,
    DXGI_OUTDUPL_MOVE_RECT, IDXGIAdapter1, IDXGIFactory1, IDXGIOutput, IDXGIOutput1, IDXGIOutput5,
    IDXGIOutputDuplication, IDXGIResource,
};
use windows::Win32::Graphics::Gdi::HMONITOR;
use windows::core::Interface;

use super::capture::{CaptureError, FrameSource, Staging, failed};
use super::display::{self, PhysicalPixels, pixel_rect};
use super::frame_pool::SourceFrame;
use super::geometry::PixelRect;
use crate::platform::CaptureMethod;

/// How long one wait for a new frame lasts; also the longest a stop request waits for the capture thread.
const FRAME_WAIT_MS: u32 = 100;

/// The DXGI output that shows `monitor`, with the adapter it belongs to: on laptops with two GPUs only the one driving
/// the display can duplicate it.
fn find_output(monitor: HMONITOR) -> Result<(IDXGIAdapter1, IDXGIOutput), CaptureError> {
    // SAFETY: COM calls on owned interfaces; the loops end at DXGI_ERROR_NOT_FOUND.
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1().map_err(failed("CreateDXGIFactory1"))?;
        for adapter_index in 0.. {
            let adapter = match factory.EnumAdapters1(adapter_index) {
                Ok(adapter) => adapter,
                Err(error) if error.code() == DXGI_ERROR_NOT_FOUND => break,
                Err(error) => return Err(failed("EnumAdapters1")(error)),
            };
            for output_index in 0.. {
                let output = match adapter.EnumOutputs(output_index) {
                    Ok(output) => output,
                    Err(error) if error.code() == DXGI_ERROR_NOT_FOUND => break,
                    Err(error) => return Err(failed("EnumOutputs")(error)),
                };
                if output
                    .GetDesc()
                    .map_err(failed("IDXGIOutput::GetDesc"))?
                    .Monitor
                    == monitor
                {
                    return Ok((adapter, output));
                }
            }
        }
    }
    Err(CaptureError::NoOutput)
}

fn create_device(
    adapter: &IDXGIAdapter1,
) -> Result<(ID3D11Device, ID3D11DeviceContext), CaptureError> {
    let levels = [
        D3D_FEATURE_LEVEL_11_0,
        D3D_FEATURE_LEVEL_10_1,
        D3D_FEATURE_LEVEL_10_0,
    ];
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
        )
        .map_err(failed("D3D11CreateDevice on the display's adapter"))?;
    }
    device.zip(context).ok_or(CaptureError::Lost)
}

/// Duplication in BGRA even when the desktop runs in HDR or another format (`DuplicateOutput1`, Windows 10 1703+), with
/// the older call for drivers that lack it or refuse it.
fn duplicate(
    output: &IDXGIOutput,
    device: &ID3D11Device,
) -> Result<IDXGIOutputDuplication, CaptureError> {
    // SAFETY: COM calls on owned interfaces.
    unsafe {
        if let Ok(duplication) = output
            .cast::<IDXGIOutput5>()
            .and_then(|output5| output5.DuplicateOutput1(device, 0, &[DXGI_FORMAT_B8G8R8A8_UNORM]))
        {
            return Ok(duplication);
        }
        let output1 = output
            .cast::<IDXGIOutput1>()
            .map_err(failed("IDXGIOutput1"))?;
        output1
            .DuplicateOutput(device)
            .map_err(failed("DuplicateOutput"))
    }
}

/// An open duplication with its staging texture.
pub(super) struct Duplication {
    duplication: IDXGIOutputDuplication,
    staging: Staging,
    holds_whole_frame: bool,
    dirty: Vec<RECT>,
    moves: Vec<DXGI_OUTDUPL_MOVE_RECT>,
    changed: Vec<PixelRect>,
}

impl Duplication {
    pub fn open_primary() -> Result<Self, CaptureError> {
        let monitor = {
            let _pixels = PhysicalPixels::enter();
            display::primary_monitor()?
        };
        let (adapter, output) = find_output(monitor.handle)?;
        let (device, context) = create_device(&adapter)?;
        let duplication = duplicate(&output, &device)?;
        // SAFETY: plain query on an owned interface.
        let desc = unsafe { duplication.GetDesc() };
        if desc.Rotation != DXGI_MODE_ROTATION_IDENTITY
            && desc.Rotation != DXGI_MODE_ROTATION_UNSPECIFIED
        {
            return Err(CaptureError::Rotated);
        }
        let staging = Staging::new(&device, context, desc.ModeDesc.Width, desc.ModeDesc.Height)?;
        Ok(Self {
            duplication,
            staging,
            holds_whole_frame: false,
            dirty: Vec::new(),
            moves: Vec::new(),
            changed: Vec::new(),
        })
    }

    /// Copies what changed into the staging texture, or returns `false` when only the mouse pointer moved.
    fn copy_changes(
        &mut self,
        info: &DXGI_OUTDUPL_FRAME_INFO,
        resource: Option<IDXGIResource>,
    ) -> Result<bool, CaptureError> {
        if info.LastPresentTime == 0 {
            return Ok(false);
        }
        let texture: ID3D11Texture2D = resource
            .ok_or(CaptureError::Lost)?
            .cast()
            .map_err(failed("desktop image texture"))?;
        self.read_changed_rects(info.TotalMetadataBufferSize)?;
        if self.changed.is_empty() {
            return Ok(false);
        }
        self.staging.copy_rects(&texture, &self.changed);
        self.holds_whole_frame = true;
        Ok(true)
    }

    /// Fills `self.changed` with the frame's dirty rectangles and the destinations of its moved ones; the whole frame
    /// when the staging texture does not hold a complete picture yet.
    fn read_changed_rects(&mut self, metadata_bytes: u32) -> Result<(), CaptureError> {
        self.changed.clear();
        let bounds = self.staging.bounds();
        if !self.holds_whole_frame {
            self.changed.push(bounds);
            return Ok(());
        }
        let bytes = metadata_bytes as usize;
        self.moves.resize(
            bytes / size_of::<DXGI_OUTDUPL_MOVE_RECT>(),
            DXGI_OUTDUPL_MOVE_RECT::default(),
        );
        self.dirty
            .resize(bytes / size_of::<RECT>(), RECT::default());
        let (mut move_bytes, mut dirty_bytes) = (0u32, 0u32);
        // SAFETY: each buffer is as large as the size passed with it; Windows writes at most that much.
        unsafe {
            self.duplication
                .GetFrameMoveRects(
                    byte_len(&self.moves),
                    self.moves.as_mut_ptr(),
                    &mut move_bytes,
                )
                .map_err(failed("GetFrameMoveRects"))?;
            self.duplication
                .GetFrameDirtyRects(
                    byte_len(&self.dirty),
                    self.dirty.as_mut_ptr(),
                    &mut dirty_bytes,
                )
                .map_err(failed("GetFrameDirtyRects"))?;
        }
        self.moves
            .truncate(move_bytes as usize / size_of::<DXGI_OUTDUPL_MOVE_RECT>());
        self.dirty
            .truncate(dirty_bytes as usize / size_of::<RECT>());
        let moved = self.moves.iter().map(|m| m.DestinationRect);
        let rects = self
            .dirty
            .iter()
            .copied()
            .chain(moved)
            .filter_map(|r| pixel_rect(r).clipped_to(bounds));
        self.changed.extend(rects);
        Ok(())
    }
}

impl FrameSource for Duplication {
    fn next_frame(
        &mut self,
        on_frame: &mut dyn FnMut(&SourceFrame<'_>),
    ) -> Result<(), CaptureError> {
        let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut resource: Option<IDXGIResource> = None;
        // SAFETY: out-parameters are valid locals.
        match unsafe {
            self.duplication
                .AcquireNextFrame(FRAME_WAIT_MS, &mut info, &mut resource)
        } {
            Ok(()) => {}
            Err(error) if error.code() == DXGI_ERROR_WAIT_TIMEOUT => return Ok(()),
            Err(error) => return Err(failed("AcquireNextFrame")(error)),
        }
        let copied = self.copy_changes(&info, resource);
        // Mapping waits for the GPU copies, so the desktop image can be handed back before the frame is delivered.
        let mapped = match copied {
            Ok(true) => Some(self.staging.map()),
            Ok(false) => None,
            Err(error) => Some(Err(error)),
        };
        // SAFETY: a frame was acquired above and is released once.
        let released = unsafe { self.duplication.ReleaseFrame() }.map_err(failed("ReleaseFrame"));
        if let Some(mapped) = mapped {
            mapped?.deliver(&self.changed, on_frame);
        }
        released
    }

    fn method(&self) -> CaptureMethod {
        CaptureMethod::DesktopDuplication
    }
}

fn byte_len<T>(items: &[T]) -> u32 {
    // Metadata buffers are sized from a u32 byte count, so this cannot overflow.
    size_of_val(items) as u32
}
