//! The running capture's stream: starting it, telling its frames from those of a stream it replaced, starting it again
//! on another display or after it failed, and ending everything when the person stopped it with the system's own
//! control (macOS's Stop Sharing).
use std::sync::atomic::Ordering;
use std::sync::{Arc, PoisonError, Weak};
use std::thread;

use super::{Capture, CaptureEnded, Frames, Newest, ScreenFeed};
use crate::error::{DeviceError, Result};
use crate::geometry::Display;
use crate::platform::{CaptureStream, CapturedFrame, FrameReceiver, StreamEnd};

/// How often a lost capture is started again for a viewer who still watches.
const STARTS_FOR_VIEWER: u32 = 3;

/// A stream that is running, with the display it captures.
pub(super) struct Running {
    pub stream: Box<dyn CaptureStream>,
    pub display: Display,
    id: u64,
}

/// Where one stream delivers: frames of a stream that was replaced are dropped.
struct StreamFrames {
    frames: Arc<Frames>,
    feed: Weak<ScreenFeed>,
    id: u64,
}

impl FrameReceiver for StreamFrames {
    fn receive(&self, frame: Arc<dyn CapturedFrame>) {
        self.frames.receive(self.id, frame);
    }

    fn stalled(&self) {
        if self.frames.current_stream.load(Ordering::SeqCst) == self.id {
            self.frames.stalled.store(true, Ordering::Relaxed);
        }
    }

    fn stream_ended(&self, end: StreamEnd) {
        // On a thread of its own: dropping the stream waits for the system, which may be the caller.
        if let Some(feed) = self.feed.upgrade() {
            let id = self.id;
            thread::spawn(move || feed.stream_ended(id, end));
        }
    }
}

/// How a viewer's input must wait for the display.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Waiting {
    Nothing,
    /// The capture restarted on another display and its first picture is not out yet.
    ForNewPicture,
}

impl ScreenFeed {
    /// The running stream's display; starts the stream when none runs, or again on the display as it is now when
    /// that changed. Returns the display, and whether it changed.
    pub(super) fn ensure_stream(&self, capture: &mut Capture) -> Result<(Display, bool)> {
        let now = self.platform.display()?;
        match &capture.stream {
            Some(running) if running.display == now => Ok((now, false)),
            Some(_) => {
                let replaced = capture.stream.take();
                self.start_stream(capture, now)?;
                drop(replaced);
                Ok((now, true))
            }
            None => {
                self.start_stream(capture, now)?;
                Ok((now, false))
            }
        }
    }

    /// The display a viewer's input refers to. Refuses input with [`DeviceError::NotShared`] while no viewer watches
    /// (input on its way when the session ended must not start a capture), and with
    /// [`DeviceError::DisplayChanged`] when the display changed (the capture then restarts on it) and until the first
    /// picture of a started capture is out.
    pub(crate) fn display_for_input(&self) -> Result<Display> {
        let mut capture = self.lock();
        if capture.viewers == 0 {
            return Err(DeviceError::NotShared);
        }
        if capture.stream.is_none() {
            // The capture is being started again for this viewer (`restore_for_viewer`); a start here would race it.
            return Err(DeviceError::DisplayChanged);
        }
        let (display, changed) = self.ensure_stream(&mut capture)?;
        if changed || self.waiting() == Waiting::ForNewPicture {
            return Err(DeviceError::DisplayChanged);
        }
        Ok(display)
    }

    /// Starts the running stream again on the display as it is now, when that changed. For a viewer who only
    /// watches, and so sends no input that would notice.
    pub(super) fn follow_display(&self, capture: &mut Capture) {
        if capture.stream.is_some() {
            // A display that cannot be read now is tried again at the next glance.
            self.ensure_stream(capture).ok();
        }
    }

    fn waiting(&self) -> Waiting {
        if self.frames.awaiting_new_display.load(Ordering::SeqCst) {
            Waiting::ForNewPicture
        } else {
            Waiting::Nothing
        }
    }

    fn start_stream(&self, capture: &mut Capture, display: Display) -> Result<()> {
        capture.next_stream_id += 1;
        let id = capture.next_stream_id;
        {
            // Before the start, which may already deliver the first frame; under the viewer's lock, so that no frame
            // of the stream this one replaces reaches the viewer afterwards.
            let _viewer = self
                .frames
                .viewer
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            self.frames.current_stream.store(id, Ordering::SeqCst);
            self.frames
                .awaiting_new_display
                .store(true, Ordering::SeqCst);
        }
        *self
            .frames
            .newest
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Newest::default();
        let receiver = Arc::new(StreamFrames {
            frames: Arc::clone(&self.frames),
            feed: self.me.clone(),
            id,
        });
        let stream = self.platform.start_capture(&display, receiver)?;
        capture.stream = Some(Running {
            stream,
            display,
            id,
        });
        Ok(())
    }

    /// The stream `id` ended by itself. The person's stop ends the viewers and stops the agents; a failure restarts the
    /// stream once while it is in use.
    fn stream_ended(&self, id: u64, end: StreamEnd) {
        let (ended, told) = {
            let mut capture = self.lock();
            if capture.stream.as_ref().map(|running| running.id) != Some(id) {
                return;
            }
            let ended = capture.stream.take();
            let told = match &end {
                StreamEnd::StoppedByPerson => {
                    self.forget_viewers(&mut capture);
                    Some(CaptureEnded::StoppedByPerson)
                }
                StreamEnd::Failed(_) => self.restart_once(&mut capture),
            };
            (ended, told)
        };
        // Sessions and agents end first: dropping the stream may wait seconds for the system.
        if let Some(told) = told {
            self.tell_capture_ended(told);
        }
        drop(ended);
        self.forget_frames_if_stopped();
    }

    /// Forgets the frames when no stream runs; under the capture's lock, so a stream started meanwhile keeps its own.
    pub(super) fn forget_frames_if_stopped(&self) {
        let capture = self.lock();
        if capture.stream.is_none() {
            self.forget_frames();
        }
    }

    /// For a viewer still watching a capture that was lost (a start that failed after a display change or a
    /// failure): starts it again, at most [`STARTS_FOR_VIEWER`] times. Then, or without the permission to capture, the
    /// viewers lose it: their sessions end and their input is refused.
    pub(super) fn restore_for_viewer(&self) {
        let lost = {
            let mut capture = self.lock();
            if capture.stream.is_some() || capture.viewers == 0 {
                return;
            }
            if capture.starts_for_viewer >= STARTS_FOR_VIEWER {
                self.forget_viewers(&mut capture);
                Some(CaptureEnded::Lost)
            } else if !self.platform.permissions().screen_capture {
                self.lose_without_permission(&mut capture)
            } else {
                capture.starts_for_viewer += 1;
                // A start that fails again is tried after the next pause.
                self.ensure_stream(&mut capture).ok();
                None
            }
        };
        if let Some(lost) = lost {
            self.tell_capture_ended(lost);
        }
    }

    /// Starts a failed stream again, once, while it is in use. Returns how the viewers lost it, when they did.
    fn restart_once(&self, capture: &mut Capture) -> Option<CaptureEnded> {
        if !capture.in_use(self.linger) || capture.restarted_after_failure {
            return None;
        }
        if !self.platform.permissions().screen_capture {
            return self.lose_without_permission(capture);
        }
        capture.restarted_after_failure = true;
        // A stream that cannot start again leaves no capture; a watching viewer's glances try again.
        if let Ok(display) = self.platform.display() {
            self.start_stream(capture, display).ok();
        }
        None
    }

    /// Without the permission to capture, starting again would make the system ask, which only the person may
    /// cause: nothing starts, and watching viewers lose the capture. Returns how they lost it, when there were any.
    fn lose_without_permission(&self, capture: &mut Capture) -> Option<CaptureEnded> {
        if capture.viewers == 0 {
            return None;
        }
        self.forget_viewers(capture);
        Some(CaptureEnded::Lost)
    }

    /// No viewer is watching any more, and none is glanced at.
    pub(super) fn forget_viewers(&self, capture: &mut Capture) {
        capture.viewers = 0;
        self.viewer_generation.fetch_add(1, Ordering::SeqCst);
        *self
            .frames
            .viewer
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = None;
    }

    /// Forgets the frames of a stream that ended, so no answer shows them.
    pub(super) fn forget_frames(&self) {
        self.frames.current_stream.store(0, Ordering::SeqCst);
        self.frames
            .awaiting_new_display
            .store(false, Ordering::SeqCst);
        *self
            .frames
            .newest
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Newest::default();
    }
}
