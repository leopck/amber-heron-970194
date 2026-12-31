//! Screen capture of the primary monitor, on a thread of its own.
//!
//! DXGI desktop duplication first (`duplication.rs`): it reports the rectangles that changed and the ones that moved on
//! every Windows 10 release this app supports, so only those are copied off the GPU and only those reach the encoder.
//! Windows refuses duplication in some places (virtual machines with a display-only adapter, Remote Desktop sessions);
//! there Windows.Graphics.Capture takes over (`graphics_capture.rs`), which works through the compositor but reports no
//! changed rectangles before Windows 11 24H2, so its frames are compared by the encoder instead.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::thread::JoinHandle;
use std::time::Duration;

use windows::Win32::Foundation::E_ACCESSDENIED;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BOX, D3D11_CPU_ACCESS_READ, D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{
    DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_NOT_CURRENTLY_AVAILABLE, DXGI_ERROR_SESSION_DISCONNECTED,
};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};

use super::display;
use super::duplication::Duplication;
use super::frame_pool::SourceFrame;
use super::geometry::PixelRect;
use super::graphics_capture::GraphicsCapture;
use crate::platform::CaptureMethod;

/// The pause before capture is tried again after Windows took it away (a full-screen game, a mode change, the secure
/// desktop of an administrator prompt or the lock screen).
const REOPEN_PAUSE: Duration = Duration::from_millis(250);
/// The longest `Capture::start` waits for the graphics driver to open a capture.
const OPEN_DEADLINE: Duration = Duration::from_secs(10);
/// How long the first opening is tried again before `Capture::start` gives up. Right after a display change Windows
/// refuses duplication for a moment, and a start at that moment must not fail for good.
const OPEN_RETRY: Duration = Duration::from_secs(3);
/// The longest dropping a capture waits for its thread; a thread stuck in the driver is left to end on its own, so
/// stopping never hangs.
const STOP_DEADLINE: Duration = Duration::from_secs(1);

#[derive(Debug, thiserror::Error)]
pub enum CaptureError {
    #[error(transparent)]
    Display(#[from] display::DisplayError),
    #[error("no graphics adapter shows the primary display")]
    NoOutput,
    #[error(
        "the primary display is rotated; only displays in their normal orientation can be shared"
    )]
    Rotated,
    #[error(
        "Windows shows a secure screen (sign-in or an administrator prompt) that cannot be captured"
    )]
    SecureDesktop,
    #[error("too many apps capture the screen at once; close one and try again")]
    Busy,
    #[error("Windows took the screen away from the capture")]
    Lost,
    #[error("this Windows does not offer Windows.Graphics.Capture")]
    GraphicsCaptureMissing,
    #[error("{step} failed: {source}")]
    Failed {
        step: &'static str,
        source: windows::core::Error,
    },
    #[error(
        "the screen cannot be captured here: desktop duplication: {duplication}; Windows.Graphics.Capture: {graphics_capture}"
    )]
    Unavailable {
        duplication: Box<CaptureError>,
        graphics_capture: Box<CaptureError>,
    },
    #[error("the capture thread could not start: {0}")]
    Thread(#[from] std::io::Error),
    #[error("the graphics driver did not open a screen capture within {0:?}")]
    OpenTimedOut(Duration),
}

impl CaptureError {
    /// Whether the same capture can resume by opening it again a little later.
    fn is_temporary(&self) -> bool {
        matches!(
            self,
            CaptureError::Lost | CaptureError::SecureDesktop | CaptureError::Busy
        )
    }
}

/// Turns a failed call into the interruption it documents, or into a failure of `step`.
pub(super) fn failed(step: &'static str) -> impl Fn(windows::core::Error) -> CaptureError {
    move |error| match error.code() {
        code if code == DXGI_ERROR_ACCESS_LOST || code == DXGI_ERROR_SESSION_DISCONNECTED => {
            CaptureError::Lost
        }
        code if code == E_ACCESSDENIED => CaptureError::SecureDesktop,
        code if code == DXGI_ERROR_NOT_CURRENTLY_AVAILABLE => CaptureError::Busy,
        _ => CaptureError::Failed {
            step,
            source: error,
        },
    }
}

/// Where frames come from: desktop duplication or Windows.Graphics.Capture.
pub(super) trait FrameSource {
    /// Waits briefly for a new frame and hands it to `on_frame` when its picture changed.
    fn next_frame(
        &mut self,
        on_frame: &mut dyn FnMut(&SourceFrame<'_>),
    ) -> Result<(), CaptureError>;

    fn method(&self) -> CaptureMethod;
}

/// Desktop duplication where Windows offers it, Windows.Graphics.Capture elsewhere.
fn open_source() -> Result<Box<dyn FrameSource>, CaptureError> {
    let duplication = match Duplication::open_primary() {
        Ok(duplication) => return Ok(Box::new(duplication)),
        Err(error) if error.is_temporary() || matches!(error, CaptureError::Rotated) => {
            return Err(error);
        }
        Err(error) => error,
    };
    match GraphicsCapture::open_primary() {
        Ok(capture) => Ok(Box::new(capture)),
        Err(error) => Err(CaptureError::Unavailable {
            duplication: Box::new(duplication),
            graphics_capture: Box::new(error),
        }),
    }
}

/// A running capture; frames arrive on its own thread until it is dropped.
pub struct Capture {
    stop: Arc<AtomicBool>,
    /// Set by the capture thread whenever it (re)opens: after an interruption it may land on the other method.
    method: Arc<Mutex<CaptureMethod>>,
    thread: Option<JoinHandle<()>>,
    /// Disconnects when the capture thread ends.
    ended: mpsc::Receiver<()>,
}

impl Capture {
    /// Opens capture of the primary monitor and calls `on_frame` with every frame that changed (the whole frame after
    /// each (re)opening), borrowed for the duration of the call. Fails at once when capture cannot be opened; later
    /// interruptions are bridged by opening it again.
    pub fn start(
        on_frame: impl FnMut(&SourceFrame<'_>) + Send + 'static,
    ) -> Result<Self, CaptureError> {
        let stop = Arc::new(AtomicBool::new(false));
        let (opened_tx, opened_rx) = mpsc::sync_channel(1);
        let (ended_tx, ended) = mpsc::channel::<()>();
        let thread_stop = Arc::clone(&stop);
        let thread = std::thread::Builder::new()
            .name("agenthub-capture".into())
            .spawn(move || {
                let _ended = ended_tx;
                capture_thread(&thread_stop, opened_tx, on_frame);
            })?;
        let method = match opened_rx.recv_timeout(OPEN_DEADLINE) {
            Ok(Ok(method)) => method,
            Ok(Err(error)) => return Err(error),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                // The thread stops by itself once the driver returns.
                stop.store(true, Ordering::Relaxed);
                return Err(CaptureError::OpenTimedOut(OPEN_DEADLINE));
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => return Err(CaptureError::Lost),
        };
        Ok(Self {
            stop,
            method,
            thread: Some(thread),
            ended,
        })
    }

    /// How the screen is captured now.
    pub fn method(&self) -> CaptureMethod {
        *self.method.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let ended = matches!(
            self.ended.recv_timeout(STOP_DEADLINE),
            Err(mpsc::RecvTimeoutError::Disconnected)
        );
        if let Some(thread) = self.thread.take().filter(|_| ended) {
            // A panic on the capture thread has already been reported by the panic hook; nothing is left to clean up.
            let _ = thread.join();
        }
    }
}

fn capture_thread(
    stop: &AtomicBool,
    opened: mpsc::SyncSender<Result<Arc<Mutex<CaptureMethod>>, CaptureError>>,
    mut on_frame: impl FnMut(&SourceFrame<'_>),
) {
    // Windows.Graphics.Capture is a WinRT API and needs this thread in an apartment. This thread is the capture's own,
    // so it stays initialised until the thread ends.
    // SAFETY: initialises COM for this thread only.
    let first = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }
        .ok()
        .map_err(failed("CoInitializeEx"))
        .and_then(|()| open_first(stop));
    let mut source = match first {
        Ok(source) => source,
        Err(error) => {
            let _ = opened.send(Err(error));
            return;
        }
    };
    let method = Arc::new(Mutex::new(source.method()));
    // The receiver waits in `Capture::start`; it can only be gone if that thread panicked.
    let _ = opened.send(Ok(Arc::clone(&method)));
    while !stop.load(Ordering::Relaxed) {
        if let Err(error) = source.next_frame(&mut on_frame) {
            drop(source);
            if !error.is_temporary() {
                // A driver error that is not one of the documented interruptions: start over from a new device,
                // which is how Windows expects clients to handle device removal.
                std::thread::sleep(REOPEN_PAUSE);
            }
            match reopen(stop) {
                Some(reopened) => source = reopened,
                None => return,
            }
            *method.lock().unwrap_or_else(PoisonError::into_inner) = source.method();
        }
    }
}

/// Opens the capture, trying again for [`OPEN_RETRY`] while Windows refuses it, and gives the last refusal after that.
fn open_first(stop: &AtomicBool) -> Result<Box<dyn FrameSource>, CaptureError> {
    let started = std::time::Instant::now();
    loop {
        match open_source() {
            Ok(source) => return Ok(source),
            Err(error) if started.elapsed() >= OPEN_RETRY || stop.load(Ordering::Relaxed) => {
                return Err(error);
            }
            Err(_) => std::thread::sleep(REOPEN_PAUSE),
        }
    }
}

/// Opens the capture again, pausing between tries, until it works or `stop` is set.
fn reopen(stop: &AtomicBool) -> Option<Box<dyn FrameSource>> {
    while !stop.load(Ordering::Relaxed) {
        std::thread::sleep(REOPEN_PAUSE);
        if let Ok(source) = open_source() {
            return Some(source);
        }
    }
    None
}

/// A CPU-readable texture that always holds the whole last frame: sources copy what changed into it, and the frame pool
/// reads it in place while it is mapped.
pub(super) struct Staging {
    context: ID3D11DeviceContext,
    texture: ID3D11Texture2D,
    pub width: u32,
    pub height: u32,
}

impl Staging {
    pub fn new(
        device: &ID3D11Device,
        context: ID3D11DeviceContext,
        width: u32,
        height: u32,
    ) -> Result<Self, CaptureError> {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
        };
        let mut texture = None;
        // SAFETY: `desc` describes a valid staging texture; the out-parameter is a local.
        unsafe { device.CreateTexture2D(&desc, None, Some(&mut texture)) }
            .map_err(failed("CreateTexture2D"))?;
        let texture = texture.ok_or(CaptureError::Lost)?;
        Ok(Self {
            context,
            texture,
            width,
            height,
        })
    }

    pub fn bounds(&self) -> PixelRect {
        PixelRect {
            left: 0,
            top: 0,
            right: self.width as i32,
            bottom: self.height as i32,
        }
    }

    /// Copies `rects` of `source`, a texture of the same size and format, into the staging texture.
    pub fn copy_rects(&self, source: &ID3D11Texture2D, rects: &[PixelRect]) {
        for rect in rects {
            let area = D3D11_BOX {
                left: rect.left as u32,
                top: rect.top as u32,
                front: 0,
                right: rect.right as u32,
                bottom: rect.bottom as u32,
                back: 1,
            };
            // SAFETY: both textures have the frame's size and format, and `area` lies inside them (clipped to bounds).
            unsafe {
                self.context.CopySubresourceRegion(
                    &self.texture,
                    0,
                    area.left,
                    area.top,
                    0,
                    source,
                    0,
                    Some(&area),
                )
            };
        }
    }

    /// Maps the texture for reading, which waits until the GPU finished the copies queued before.
    pub fn map(&self) -> Result<MappedStaging<'_>, CaptureError> {
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        // SAFETY: the texture was created with CPU read access; `mapped` is a valid out-parameter.
        unsafe {
            self.context
                .Map(&self.texture, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
        }
        .map_err(failed("Map"))?;
        Ok(MappedStaging {
            staging: self,
            mapped,
        })
    }
}

/// The staging texture while mapped; unmapped on drop.
pub(super) struct MappedStaging<'a> {
    staging: &'a Staging,
    mapped: D3D11_MAPPED_SUBRESOURCE,
}

impl MappedStaging<'_> {
    pub fn deliver(&self, changed: &[PixelRect], on_frame: &mut dyn FnMut(&SourceFrame<'_>)) {
        let stride = self.mapped.RowPitch as usize;
        let height = self.staging.height;
        // SAFETY: the texture stays mapped while `self` lives; a mapped 2-D texture spans RowPitch × height bytes.
        let bgra = unsafe {
            std::slice::from_raw_parts(self.mapped.pData.cast::<u8>(), stride * height as usize)
        };
        on_frame(&SourceFrame {
            width: self.staging.width,
            height,
            stride,
            bgra,
            changed,
        });
    }
}

impl Drop for MappedStaging<'_> {
    fn drop(&mut self) {
        // SAFETY: mapped in `Staging::map`; nothing borrowed from the mapping outlives `self`.
        unsafe { self.staging.context.Unmap(&self.staging.texture, 0) };
    }
}
