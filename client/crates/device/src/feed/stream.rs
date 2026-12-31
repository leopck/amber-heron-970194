//! The running capture's stream: starting it, telling its frames from those of a stream it replaced, starting it again
//! on another display or after it failed, and ending everything when the person stopped it with the system's own
//! control (macOS's Stop Sharing).
use std::sync::atomic::Ordering;
use std::sync::{Arc, PoisonError, Weak};
use std::thread;

use super::{Capture, Frames, Newest, ScreenFeed};
use crate::error::{DeviceError, Result};
use crate::geometry::Display;
use crate::platform::{CaptureStream, CapturedFrame, FrameReceiver, StreamEnd};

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

impl StreamFrames {
    fn is_current(&self) -> bool {
        self.frames.current_stream.load(Ordering::SeqCst) == self.id
    }
}

impl FrameReceiver for StreamFrames {
    fn receive(&self, frame: Arc<dyn CapturedFrame>) {
        if self.is_current() {
            self.frames.receive(frame);
        }
    }

    fn stalled(&self) {
        if self.is_current() {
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
                // Before the start, which may already deliver the first picture of the new display.
                self.frames
                    .awaiting_new_display
                    .store(true, Ordering::SeqCst);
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

    /// The display a viewer's input refers to. Refuses input with [`DeviceError::DisplayChanged`] when the display
    /// changed (the capture then restarts on it) and until the first picture of the new display is out.
    pub(crate) fn display_for_input(&self) -> Result<Display> {
        let mut capture = self.lock();
        let (display, changed) = self.ensure_stream(&mut capture)?;
        if changed || self.waiting() == Waiting::ForNewPicture {
            return Err(DeviceError::DisplayChanged);
        }
        Ok(display)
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
        // Before the start: the first frame may arrive while it runs.
        self.frames.current_stream.store(id, Ordering::SeqCst);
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
        let ended = {
            let mut capture = self.lock();
            if capture.stream.as_ref().map(|running| running.id) != Some(id) {
                return;
            }
            let ended = capture.stream.take();
            match &end {
                StreamEnd::StoppedByPerson => self.forget_viewers(&mut capture),
                StreamEnd::Failed(_) => self.restart_once(&mut capture),
            }
            ended
        };
        drop(ended);
        if self.lock().stream.is_none() {
            self.forget_frames();
        }
        if end == StreamEnd::StoppedByPerson
            && let Some(sharing_stopped) = self.sharing_stopped.get()
        {
            sharing_stopped();
        }
    }

    fn restart_once(&self, capture: &mut Capture) {
        if !capture.in_use(self.linger) || capture.restarted_after_failure {
            return;
        }
        capture.restarted_after_failure = true;
        // A stream that cannot start again leaves no capture; the next call or viewer tries anew.
        if let Ok(display) = self.platform.display() {
            self.start_stream(capture, display).ok();
        }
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
