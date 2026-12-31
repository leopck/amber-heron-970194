//! Capture of the main display with ScreenCaptureKit. It delivers a frame only when something changed, together
//! with the rectangles that changed; the frames stay in IOSurface-backed buffers and are read in place.
use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;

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
    SCContentFilter, SCDisplay, SCFrameStatus, SCShareableContent, SCStream, SCStreamConfiguration,
    SCStreamFrameInfoDirtyRects, SCStreamFrameInfoStatus, SCStreamOutput, SCStreamOutputType,
};

use crate::error::{DeviceError, Result};
use crate::geometry::Display;
use crate::platform::{CaptureMethod, CaptureStream, CapturedFrame, FrameReceiver};

const FRAMES_PER_SECOND: i32 = 60;
/// Frames ScreenCaptureKit may have out at once: the newest one kept by the shared part, one with core's encoder,
/// and room to keep capturing meanwhile.
const QUEUE_DEPTH: isize = 5;
/// How long starting or stopping may take before it counts as failed.
const COMPLETION_TIMEOUT: Duration = Duration::from_secs(5);

pub(super) struct MacCapture {
    stream: Retained<SCStream>,
    _output: Retained<FrameOutput>,
}

// SAFETY: SCStream may be started and stopped from any thread, and the output object is only used by the stream's
// own queue after it was added.
unsafe impl Send for MacCapture {}

impl CaptureStream for MacCapture {
    fn method(&self) -> CaptureMethod {
        CaptureMethod::ScreenCaptureKit
    }
}

impl MacCapture {
    pub fn start(display: &Display, frames: Arc<dyn FrameReceiver>) -> Result<Self> {
        let sc_display = main_sc_display()?;
        // SAFETY: plain ScreenCaptureKit object construction with valid arguments.
        let (stream, output) = unsafe {
            let filter = SCContentFilter::initWithDisplay_excludingWindows(
                SCContentFilter::alloc(),
                &sc_display.0,
                &NSArray::new(),
            );
            let config = configuration(display);
            let stream = SCStream::initWithFilter_configuration_delegate(
                SCStream::alloc(),
                &filter,
                &config,
                None,
            );
            let output = FrameOutput::new(frames);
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
            (stream, output)
        };
        // SAFETY: the block lives until the completion handler was called or the wait gave up.
        wait_for_completion("SCStream.startCapture", |done| unsafe {
            stream.startCaptureWithCompletionHandler(Some(done))
        })?;
        Ok(Self {
            stream,
            _output: output,
        })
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
unsafe fn configuration(display: &Display) -> Retained<SCStreamConfiguration> {
    // SAFETY: setters of a fresh configuration object.
    unsafe {
        let config = SCStreamConfiguration::new();
        config.setWidth(display.size.width as usize);
        config.setHeight(display.size.height as usize);
        config.setPixelFormat(kCVPixelFormatType_32BGRA);
        config.setMinimumFrameInterval(CMTime {
            value: 1,
            timescale: FRAMES_PER_SECOND,
            flags: CMTimeFlags::Valid,
            epoch: 0,
        });
        config.setShowsCursor(true);
        config.setQueueDepth(QUEUE_DEPTH);
        config
    }
}

/// An object that crossed from ScreenCaptureKit's completion queue to the waiting thread.
struct Handed<T>(T);

// SAFETY: only used for ScreenCaptureKit's immutable content descriptions, handed over once.
unsafe impl<T> Send for Handed<T> {}

fn main_sc_display() -> Result<Handed<Retained<SCDisplay>>> {
    let (send, receive) = mpsc::channel();
    let main = CGMainDisplayID();
    let block = RcBlock::new(
        move |content: *mut SCShareableContent, error: *mut NSError| {
            // SAFETY: ScreenCaptureKit passes either valid objects or null.
            let found = match unsafe { (content.as_ref(), error.as_ref()) } {
                (Some(content), _) => unsafe { content.displays() }
                    .iter()
                    .find(|display| unsafe { display.displayID() } == main)
                    .ok_or_else(|| {
                        DeviceError::os("SCShareableContent", "the main display is not shareable")
                    }),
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
    unsafe { SCShareableContent::getShareableContentWithCompletionHandler(&block) };
    let Handed(found) = receive
        .recv_timeout(COMPLETION_TIMEOUT)
        .map_err(|e| DeviceError::os("SCShareableContent", e))?;
    found.map(Handed)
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
    /// The first frame is the whole screen; only later ones are changes.
    had_first: AtomicBool,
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
);

impl FrameOutput {
    fn new(frames: Arc<dyn FrameReceiver>) -> Retained<Self> {
        let this = Self::alloc().set_ivars(OutputState {
            frames,
            had_first: AtomicBool::new(false),
        });
        // SAFETY: NSObject's init on a freshly allocated object.
        unsafe { msg_send![super(this), init] }
    }

    fn on_sample(&self, sample: &CMSampleBuffer) {
        // SAFETY: `sample` is a valid sample buffer for the duration of this callback.
        let Some(info) = (unsafe { frame_info(sample) }) else {
            return;
        };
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
        if let Some(frame) = MacFrame::lock(buffer, dirty) {
            state.frames.receive(Arc::new(frame));
        }
    }
}

struct FrameInfo {
    status: i64,
    /// In pixels of the frame.
    dirty: Option<Vec<CGRect>>,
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
        Some(FrameInfo { status, dirty })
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
}

// SAFETY: the pixel buffer is a thread-safe CF object, locked read-only for the frame's whole life, and nothing
// writes to it through this type.
unsafe impl Send for MacFrame {}
unsafe impl Sync for MacFrame {}

impl MacFrame {
    fn lock(buffer: CFRetained<CVPixelBuffer>, dirty: Option<Vec<CGRect>>) -> Option<Self> {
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
