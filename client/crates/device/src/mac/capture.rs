//! Capture of the main display with ScreenCaptureKit. It delivers a frame only when something changed, together
//! with the rectangles that changed; the frames stay in IOSurface-backed buffers and are read in place.
use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use agenthub_core::screen::{Frame, Rect};
use block2::RcBlock;
use dispatch2::DispatchQueue;
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::{AllocAnyThread, DefinedClass, define_class, msg_send};
use objc2_core_foundation::{CFArray, CFDictionary, CFNumber, CFRetained, CFType, CGRect};
use objc2_core_graphics::{CGMainDisplayID, CGRectMakeWithDictionaryRepresentation};
use objc2_core_media::{CMSampleBuffer, CMTime, CMTimeFlags};
use objc2_core_video::{
    CVPixelBuffer, CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow,
    CVPixelBufferGetHeight, CVPixelBufferGetPixelFormatType, CVPixelBufferGetWidth,
    CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress,
    kCVPixelFormatType_32BGRA,
};
use objc2_foundation::{NSArray, NSError, NSObject, NSObjectProtocol, NSString};
use objc2_screen_capture_kit::{
    SCContentFilter, SCDisplay, SCFrameStatus, SCScreenshotManager, SCShareableContent, SCStream,
    SCStreamConfiguration, SCStreamDelegate, SCStreamErrorCode, SCStreamFrameInfoDirtyRects,
    SCStreamFrameInfoDisplayTime, SCStreamFrameInfoStatus, SCStreamOutput, SCStreamOutputType,
    SCWindow,
};

use super::stall::{CallbackClock, StallWatch};
use crate::error::{DeviceError, Result};
use crate::geometry::Display;
use crate::platform::{CaptureMethod, CaptureStream, CapturedFrame, FrameReceiver, StreamEnd};

/// Frames ScreenCaptureKit may have out at once: the newest one kept by the shared part, one with core's encoder,
/// and room to keep capturing meanwhile.
const QUEUE_DEPTH: isize = 5;
/// No minimum interval: a frame comes with every display refresh that changed something. A limit of 1/60 s made a
/// change also wait for ScreenCaptureKit's own timer: 21.5 instead of 12.3 ms from change to frame (medians on a 60 Hz
/// CI Mac).
const NO_MINIMUM_INTERVAL: CMTime = CMTime {
    value: 0,
    timescale: 1,
    flags: CMTimeFlags::Valid,
    epoch: 0,
};
/// Small pictures are at most this wide: about 0.9 MB of pixels, whatever the display.
const SMALL_PICTURE_MAX_WIDTH: u32 = 640;
/// How long starting or stopping may take before it counts as failed.
const COMPLETION_TIMEOUT: Duration = Duration::from_secs(5);

pub(super) struct MacCapture {
    stream: Retained<SCStream>,
    pictures: Arc<Pictures>,
    _stall: Option<StallWatch>,
    _output: Retained<FrameOutput>,
}

// SAFETY: SCStream may be started and stopped from any thread, and the output object is only used by the stream's
// own queue after it was added.
unsafe impl Send for MacCapture {}

/// The stream's content filter and configuration, and a smaller one, for pictures taken apart from the stream.
struct Pictures {
    filter: Retained<SCContentFilter>,
    full: Retained<SCStreamConfiguration>,
    small: Retained<SCStreamConfiguration>,
}

// SAFETY: none of these objects is changed after the start; SCScreenshotManager only reads them, on any thread.
unsafe impl Send for Pictures {}
unsafe impl Sync for Pictures {}

/// Pictures taken apart from the stream in this process, for the live tests to report.
#[cfg(test)]
#[derive(Debug, Default)]
pub(super) struct PictureCounts {
    pub full: std::sync::atomic::AtomicU32,
    pub small: std::sync::atomic::AtomicU32,
    /// Stalls of the stream's callbacks reported to the receiver.
    pub stalls: std::sync::atomic::AtomicU32,
}

/// The error code of the last stream that stopped by itself, for the hand check to show.
#[cfg(test)]
pub(super) static LAST_STOP_CODE: std::sync::atomic::AtomicIsize =
    std::sync::atomic::AtomicIsize::new(0);

#[cfg(test)]
pub(super) static PICTURES_TAKEN: PictureCounts = PictureCounts {
    full: std::sync::atomic::AtomicU32::new(0),
    small: std::sync::atomic::AtomicU32::new(0),
    stalls: std::sync::atomic::AtomicU32::new(0),
};

impl CaptureStream for MacCapture {
    fn method(&self) -> CaptureMethod {
        CaptureMethod::ScreenCaptureKit
    }

    /// The stream at times delivers no frame for a change on a still screen until something else changes (more than
    /// half of the changes after a pause on a CI Mac, whatever the queue depth, frame limit or cursor setting).
    /// SCScreenshotManager's picture showed every one of those changes. macOS 13 lacks it.
    fn picture_now(&self) -> Result<Option<Arc<dyn CapturedFrame>>> {
        if !has_screenshots() {
            return Ok(None);
        }
        #[cfg(test)]
        PICTURES_TAKEN.full.fetch_add(1, Ordering::Relaxed);
        Ok(Some(Arc::new(self.pictures.take(&self.pictures.full)?)))
    }

    fn small_picture(&self) -> Result<Option<Arc<dyn CapturedFrame>>> {
        if !has_screenshots() {
            return Ok(None);
        }
        #[cfg(test)]
        PICTURES_TAKEN.small.fetch_add(1, Ordering::Relaxed);
        Ok(Some(Arc::new(self.pictures.take(&self.pictures.small)?)))
    }
}

impl MacCapture {
    /// Captures the main display without the windows `excluded` (CGWindowIDs, such as the overlay's: ScreenCaptureKit
    /// ignores a window's sharing type since macOS 15).
    pub fn start(
        display: &Display,
        excluded: &[u32],
        frames: Arc<dyn FrameReceiver>,
    ) -> Result<Self> {
        Self::start_with_interval(display, excluded, frames, NO_MINIMUM_INTERVAL)
    }

    /// As [`MacCapture::start`], but at most `per_second` frames: for the live tests' comparison.
    #[cfg(test)]
    pub fn start_limited(
        display: &Display,
        excluded: &[u32],
        frames: Arc<dyn FrameReceiver>,
        per_second: i32,
    ) -> Result<Self> {
        let interval = CMTime {
            value: 1,
            timescale: per_second,
            flags: CMTimeFlags::Valid,
            epoch: 0,
        };
        Self::start_with_interval(display, excluded, frames, interval)
    }

    fn start_with_interval(
        display: &Display,
        excluded: &[u32],
        frames: Arc<dyn FrameReceiver>,
        minimum_interval: CMTime,
    ) -> Result<Self> {
        let Handed(content) = shareable_content(excluded)?;
        let callbacks = Arc::new(CallbackClock::default());
        // SAFETY: plain ScreenCaptureKit object construction with valid arguments.
        let (stream, filter, config, output) = unsafe {
            let filter = SCContentFilter::initWithDisplay_excludingWindows(
                SCContentFilter::alloc(),
                &content.display,
                &content.excluded,
            );
            let config = configuration(display, minimum_interval);
            let output = FrameOutput::new(Arc::clone(&frames), Arc::clone(&callbacks));
            // The stream keeps its delegate weakly; `_output` keeps it alive as long as the stream.
            let stream = SCStream::initWithFilter_configuration_delegate(
                SCStream::alloc(),
                &filter,
                &config,
                Some(ProtocolObject::from_ref(&*output)),
            );
            let queue = DispatchQueue::new("agenthub.capture", None);
            stream
                .addStreamOutput_type_sampleHandlerQueue_error(
                    ProtocolObject::from_ref(&*output),
                    SCStreamOutputType::Screen,
                    Some(&queue),
                )
                .map_err(|e| {
                    DeviceError::os("SCStream.addStreamOutput", e.localizedDescription())
                })?;
            (stream, filter, config, output)
        };
        // SAFETY: the block lives until the completion handler was called or the wait gave up.
        wait_for_completion("SCStream.startCapture", |done| unsafe {
            stream.startCaptureWithCompletionHandler(Some(done))
        })?;
        let pictures = Arc::new(Pictures {
            filter,
            full: config,
            small: small_configuration(display),
        });
        Ok(Self {
            stream,
            _stall: has_screenshots().then(|| report_stalls(callbacks, frames)),
            pictures,
            _output: output,
        })
    }
}

/// Whether SCScreenshotManager exists here: macOS 13 lacks it.
fn has_screenshots() -> bool {
    objc2::available!(macos = 14.0)
}

/// Tells `frames` whenever the stream's callbacks stall.
fn report_stalls(callbacks: Arc<CallbackClock>, frames: Arc<dyn FrameReceiver>) -> StallWatch {
    StallWatch::start(callbacks, move || {
        #[cfg(test)]
        PICTURES_TAKEN.stalls.fetch_add(1, Ordering::Relaxed);
        frames.stalled();
    })
}

impl Pictures {
    /// A picture of what the stream shows, as `config` says, taken apart from it by SCScreenshotManager (macOS 14).
    fn take(&self, config: &SCStreamConfiguration) -> Result<MacFrame> {
        const CALL: &str = "SCScreenshotManager.captureSampleBuffer";
        let (send, receive) = mpsc::channel();
        let block = RcBlock::new(move |sample: *mut CMSampleBuffer, error: *mut NSError| {
            // SAFETY: ScreenCaptureKit passes either valid objects or null.
            let found = match unsafe { (sample.as_ref(), error.as_ref()) } {
                (Some(sample), _) => unsafe { sample.image_buffer() }
                    .ok_or_else(|| DeviceError::os(CALL, "no image")),
                (None, Some(error)) => Err(DeviceError::os(CALL, error.localizedDescription())),
                (None, None) => Err(DeviceError::os(CALL, "no picture")),
            };
            send.send(Handed(found)).ok();
        });
        // SAFETY: the stream's own filter and a configuration of this capture; ScreenCaptureKit copies the block.
        unsafe {
            SCScreenshotManager::captureSampleBufferWithFilter_configuration_completionHandler(
                &self.filter,
                config,
                Some(&block),
            );
        }
        let Handed(found) = receive
            .recv_timeout(COMPLETION_TIMEOUT)
            .map_err(|e| DeviceError::os(CALL, e))?;
        MacFrame::lock(found?, None, None)
            .ok_or_else(|| DeviceError::os(CALL, "unreadable picture"))
    }
}

#[cfg(test)]
impl MacCapture {
    pub fn counts(&self) -> &FrameCounts {
        &self._output.ivars().counts
    }
}

impl Drop for MacCapture {
    fn drop(&mut self) {
        // A stream that fails to stop has already stopped delivering; there is nothing more to undo.
        wait_for_completion("SCStream.stopCapture", |done| unsafe {
            self.stream.stopCaptureWithCompletionHandler(Some(done))
        })
        .ok();
    }
}

/// Frames in the display's own pixels, BGRA, with the cursor.
unsafe fn configuration(
    display: &Display,
    minimum_interval: CMTime,
) -> Retained<SCStreamConfiguration> {
    // SAFETY: setters of a fresh configuration object.
    unsafe {
        let config = SCStreamConfiguration::new();
        config.setWidth(display.size.width as usize);
        config.setHeight(display.size.height as usize);
        config.setPixelFormat(kCVPixelFormatType_32BGRA);
        config.setMinimumFrameInterval(minimum_interval);
        config.setShowsCursor(true);
        config.setQueueDepth(QUEUE_DEPTH);
        config
    }
}

/// The display scaled down to at most [`SMALL_PICTURE_MAX_WIDTH`] pixels wide, BGRA, with the cursor.
fn small_configuration(display: &Display) -> Retained<SCStreamConfiguration> {
    let divisor = display.size.width.div_ceil(SMALL_PICTURE_MAX_WIDTH).max(1);
    // SAFETY: setters of a fresh configuration object.
    unsafe {
        let config = SCStreamConfiguration::new();
        config.setWidth((display.size.width / divisor) as usize);
        config.setHeight((display.size.height / divisor) as usize);
        config.setPixelFormat(kCVPixelFormatType_32BGRA);
        config.setShowsCursor(true);
        config
    }
}

/// An object that crossed from ScreenCaptureKit's completion queue to the waiting thread.
struct Handed<T>(T);

// SAFETY: only used for ScreenCaptureKit's immutable content descriptions, handed over once.
unsafe impl<T> Send for Handed<T> {}

/// What a capture shows: the main display, minus the windows to leave out.
struct CaptureContent {
    display: Retained<SCDisplay>,
    excluded: Retained<NSArray<SCWindow>>,
}

/// The main display, and those of the `excluded` windows that exist, on screen or not.
fn shareable_content(excluded: &[u32]) -> Result<Handed<CaptureContent>> {
    let (send, receive) = mpsc::channel();
    let main = CGMainDisplayID();
    let excluded = excluded.to_vec();
    let block = RcBlock::new(
        move |content: *mut SCShareableContent, error: *mut NSError| {
            // SAFETY: ScreenCaptureKit passes either valid objects or null.
            let found = match unsafe { (content.as_ref(), error.as_ref()) } {
                (Some(content), _) => main_and_excluded(content, main, &excluded),
                (None, Some(error)) => Err(DeviceError::os(
                    "SCShareableContent",
                    error.localizedDescription(),
                )),
                (None, None) => Err(DeviceError::os("SCShareableContent", "no content")),
            };
            send.send(Handed(found)).ok();
        },
    );
    // SAFETY: the block is valid for the call; ScreenCaptureKit copies it.
    unsafe {
        SCShareableContent::getShareableContentExcludingDesktopWindows_onScreenWindowsOnly_completionHandler(false, false, &block)
    };
    let Handed(found) = receive
        .recv_timeout(COMPLETION_TIMEOUT)
        .map_err(|e| DeviceError::os("SCShareableContent", e))?;
    found.map(Handed)
}

fn main_and_excluded(
    content: &SCShareableContent,
    main: u32,
    excluded: &[u32],
) -> Result<CaptureContent> {
    // SAFETY: reading the properties of a valid content description.
    unsafe {
        let display = content
            .displays()
            .iter()
            .find(|display| display.displayID() == main)
            .ok_or_else(|| {
                DeviceError::os("SCShareableContent", "the main display is not shareable")
            })?;
        let windows: Vec<Retained<SCWindow>> = content
            .windows()
            .iter()
            .filter(|window| excluded.contains(&window.windowID()))
            .collect();
        Ok(CaptureContent {
            display,
            excluded: NSArray::from_retained_slice(&windows),
        })
    }
}

fn wait_for_completion(
    call: &'static str,
    start: impl FnOnce(&block2::DynBlock<dyn Fn(*mut NSError)>),
) -> Result<()> {
    let (send, receive) = mpsc::channel();
    let block = RcBlock::new(move |error: *mut NSError| {
        // SAFETY: the error is valid or null.
        let failure = unsafe { error.as_ref() }.map(|e| e.localizedDescription().to_string());
        send.send(failure).ok();
    });
    start(&block);
    match receive.recv_timeout(COMPLETION_TIMEOUT) {
        Ok(None) => Ok(()),
        Ok(Some(failure)) => Err(DeviceError::os(call, failure)),
        Err(e) => Err(DeviceError::os(call, e)),
    }
}

struct OutputState {
    frames: Arc<dyn FrameReceiver>,
    callbacks: Arc<CallbackClock>,
    /// The first frame is the whole screen; only later ones are changes.
    had_first: AtomicBool,
    /// What ScreenCaptureKit delivered, for the live tests to report.
    #[cfg(test)]
    counts: FrameCounts,
}

/// Sample buffers by SCFrameStatus (0 complete … 5 stopped), complete frames whose pixels could not be read, and
/// complete frames that came with an empty list of changed rectangles.
#[cfg(test)]
#[derive(Debug, Default)]
pub(super) struct FrameCounts {
    pub by_status: [std::sync::atomic::AtomicU32; 6],
    pub unreadable: std::sync::atomic::AtomicU32,
    pub no_rectangles: std::sync::atomic::AtomicU32,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and FrameOutput does not implement Drop.
    #[unsafe(super(NSObject))]
    #[name = "AgentHubFrameOutput"]
    #[ivars = OutputState]
    struct FrameOutput;

    unsafe impl NSObjectProtocol for FrameOutput {}

    unsafe impl SCStreamOutput for FrameOutput {
        #[unsafe(method(stream:didOutputSampleBuffer:ofType:))]
        fn stream_did_output(
            &self,
            _stream: &SCStream,
            sample: &CMSampleBuffer,
            kind: SCStreamOutputType,
        ) {
            if kind == SCStreamOutputType::Screen {
                self.on_sample(sample);
            }
        }
    }

    unsafe impl SCStreamDelegate for FrameOutput {
        #[unsafe(method(stream:didStopWithError:))]
        fn stream_did_stop(&self, _stream: &SCStream, error: &NSError) {
            #[cfg(test)]
            LAST_STOP_CODE.store(error.code(), Ordering::Relaxed);
            self.ivars().frames.stream_ended(stream_end(error));
        }
    }
);

/// Why the stream stopped: the person's Stop Sharing (`SCStreamErrorUserStopped`), or anything else.
fn stream_end(error: &NSError) -> StreamEnd {
    if error.code() == SCStreamErrorCode::UserStopped.0 {
        StreamEnd::StoppedByPerson
    } else {
        StreamEnd::Failed(error.localizedDescription().to_string())
    }
}

impl FrameOutput {
    fn new(frames: Arc<dyn FrameReceiver>, callbacks: Arc<CallbackClock>) -> Retained<Self> {
        let this = Self::alloc().set_ivars(OutputState {
            frames,
            callbacks,
            had_first: AtomicBool::new(false),
            #[cfg(test)]
            counts: FrameCounts::default(),
        });
        // SAFETY: NSObject's init on a freshly allocated object.
        unsafe { msg_send![super(this), init] }
    }

    fn on_sample(&self, sample: &CMSampleBuffer) {
        self.ivars().callbacks.record(Instant::now());
        // SAFETY: `sample` is a valid sample buffer for the duration of this callback.
        let Some(info) = (unsafe { frame_info(sample) }) else {
            return;
        };
        #[cfg(test)]
        self.count(&info);
        if info.status != SCFrameStatus::Complete.0 as i64 {
            return;
        }
        let Some(buffer) = (unsafe { sample.image_buffer() }) else {
            return;
        };
        let state = self.ivars();
        let dirty = if state.had_first.swap(true, Ordering::Relaxed) {
            info.dirty
        } else {
            None
        };
        let displayed_at = info.display_time.map(super::instant_at_host_time);
        match MacFrame::lock(buffer, dirty, displayed_at) {
            Some(frame) => state.frames.receive(Arc::new(frame)),
            #[cfg(test)]
            None => {
                state.counts.unreadable.fetch_add(1, Ordering::Relaxed);
            }
            #[cfg(not(test))]
            None => {}
        }
    }

    #[cfg(test)]
    fn count(&self, info: &FrameInfo) {
        let counts = &self.ivars().counts;
        if let Some(slot) = usize::try_from(info.status)
            .ok()
            .and_then(|s| counts.by_status.get(s))
        {
            slot.fetch_add(1, Ordering::Relaxed);
        }
        if info.status == SCFrameStatus::Complete.0 as i64
            && info.dirty.as_ref().is_some_and(Vec::is_empty)
        {
            counts.no_rectangles.fetch_add(1, Ordering::Relaxed);
        }
    }
}

struct FrameInfo {
    status: i64,
    /// In pixels of the frame.
    dirty: Option<Vec<CGRect>>,
    /// When the frame was put on the display, in host time units (mach_absolute_time).
    display_time: Option<u64>,
}

/// Reads the status and the changed rectangles that ScreenCaptureKit attaches to each frame.
unsafe fn frame_info(sample: &CMSampleBuffer) -> Option<FrameInfo> {
    // SAFETY: the attachments are an array of CFDictionaries keyed by the SCStreamFrameInfo strings, which are
    // toll-free bridged NSStrings.
    unsafe {
        let attachments = sample.sample_attachments_array(false)?;
        if attachments.count() == 0 {
            return None;
        }
        let info = attachments
            .value_at_index(0)
            .cast::<CFDictionary>()
            .as_ref()?;
        let lookup = |key: &NSString| {
            info.value((key as *const NSString).cast::<c_void>())
                .cast::<CFType>()
                .as_ref()
        };
        let status = lookup(SCStreamFrameInfoStatus)?
            .downcast_ref::<CFNumber>()?
            .as_i64()?;
        let dirty = lookup(SCStreamFrameInfoDirtyRects)
            .and_then(|rects| rects.downcast_ref::<CFArray>())
            .map(|rects| {
                (0..rects.count())
                    .filter_map(|i| {
                        let dict = rects.value_at_index(i).cast::<CFDictionary>().as_ref()?;
                        let mut rect = CGRect::default();
                        CGRectMakeWithDictionaryRepresentation(Some(dict), &mut rect)
                            .then_some(rect)
                    })
                    .collect()
            });
        let display_time = lookup(SCStreamFrameInfoDisplayTime)
            .and_then(|time| time.downcast_ref::<CFNumber>()?.as_i64())
            .and_then(|time| u64::try_from(time).ok());
        Some(FrameInfo {
            status,
            dirty,
            display_time,
        })
    }
}

/// A captured frame, locked for reading for as long as it lives.
struct MacFrame {
    buffer: CFRetained<CVPixelBuffer>,
    base: NonNull<u8>,
    width: u32,
    height: u32,
    stride: usize,
    dirty: Option<Vec<Rect>>,
    displayed_at: Option<Instant>,
}

// SAFETY: the pixel buffer is a thread-safe CF object, locked read-only for the frame's whole life, and nothing
// writes to it through this type.
unsafe impl Send for MacFrame {}
unsafe impl Sync for MacFrame {}

impl MacFrame {
    fn lock(
        buffer: CFRetained<CVPixelBuffer>,
        dirty: Option<Vec<CGRect>>,
        displayed_at: Option<Instant>,
    ) -> Option<Self> {
        if CVPixelBufferGetPixelFormatType(&buffer) != kCVPixelFormatType_32BGRA {
            return None;
        }
        // SAFETY: a valid pixel buffer; unlocked in Drop.
        if unsafe { CVPixelBufferLockBaseAddress(&buffer, CVPixelBufferLockFlags::ReadOnly) } != 0 {
            return None;
        }
        let frame = |base| {
            let width = CVPixelBufferGetWidth(&buffer) as u32;
            let height = CVPixelBufferGetHeight(&buffer) as u32;
            let dirty = dirty.map(|rects| {
                rects
                    .iter()
                    .filter_map(|r| pixel_rect(*r, width, height))
                    .collect()
            });
            Self {
                width,
                height,
                stride: CVPixelBufferGetBytesPerRow(&buffer),
                dirty,
                displayed_at,
                base,
                buffer: buffer.clone(),
            }
        };
        match NonNull::new(CVPixelBufferGetBaseAddress(&buffer).cast::<u8>()) {
            Some(base) => Some(frame(base)),
            None => {
                // SAFETY: locked just above.
                unsafe {
                    CVPixelBufferUnlockBaseAddress(&buffer, CVPixelBufferLockFlags::ReadOnly)
                };
                None
            }
        }
    }
}

impl CapturedFrame for MacFrame {
    fn frame(&self) -> Frame<'_> {
        // SAFETY: the buffer is locked and holds `stride * height` bytes from `base` until Drop.
        let bgra = unsafe {
            std::slice::from_raw_parts(self.base.as_ptr(), self.stride * self.height as usize)
        };
        Frame {
            width: self.width,
            height: self.height,
            stride: self.stride,
            bgra,
            dirty: self.dirty.as_deref(),
        }
    }

    fn displayed_at(&self) -> Option<Instant> {
        self.displayed_at
    }
}

impl Drop for MacFrame {
    fn drop(&mut self) {
        // SAFETY: locked in `lock`.
        unsafe { CVPixelBufferUnlockBaseAddress(&self.buffer, CVPixelBufferLockFlags::ReadOnly) };
    }
}

/// The whole pixels a changed rectangle touches, inside the frame.
fn pixel_rect(rect: CGRect, width: u32, height: u32) -> Option<Rect> {
    let left = rect.origin.x.floor().max(0.0) as u32;
    let top = rect.origin.y.floor().max(0.0) as u32;
    let right = ((rect.origin.x + rect.size.width).ceil().max(0.0) as u32).min(width);
    let bottom = ((rect.origin.y + rect.size.height).ceil().max(0.0) as u32).min(height);
    (right > left && bottom > top).then(|| Rect {
        x: left,
        y: top,
        w: right - left,
        h: bottom - top,
    })
}

#[cfg(test)]
mod tests {
    use objc2_core_foundation::{CGPoint, CGSize};

    use super::*;

    fn cg(x: f64, y: f64, w: f64, h: f64) -> CGRect {
        CGRect {
            origin: CGPoint { x, y },
            size: CGSize {
                width: w,
                height: h,
            },
        }
    }

    #[test]
    fn changed_rectangles_cover_every_pixel_they_touch() {
        assert_eq!(
            pixel_rect(cg(10.5, 20.2, 5.0, 5.0), 100, 100),
            Some(Rect {
                x: 10,
                y: 20,
                w: 6,
                h: 6
            })
        );
    }

    #[test]
    fn changed_rectangles_stay_inside_the_frame() {
        assert_eq!(
            pixel_rect(cg(-5.0, 90.0, 20.0, 20.0), 100, 100),
            Some(Rect {
                x: 0,
                y: 90,
                w: 15,
                h: 10
            })
        );
        assert_eq!(pixel_rect(cg(150.0, 10.0, 20.0, 20.0), 100, 100), None);
    }
}
