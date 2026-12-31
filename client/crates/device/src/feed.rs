//! One capture of the shared display, used by a viewer (frames go on to core) and by agent calls (the newest frame
//! becomes the answer's picture, and changes tell when the screen settled).
//!
//! ScreenCaptureKit at times delivers no frame for a change on a still screen until something else changes; viewer
//! and agent would go on seeing a picture that is no longer there. So the newest frame is compared with a picture
//! taken apart from the capture (`CaptureStream::picture_now`) once after injected input, when the screen was still
//! for [`RECHECK_AFTER`], and before every agent answer.
use std::mem;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, Weak};
use std::thread;
use std::time::{Duration, Instant};

use agenthub_core::host::FrameSink;
use agenthub_core::screen::Frame;

use crate::clock::{Clock, SystemClock};
use crate::error::{DeviceError, Result, StopReason};
use crate::geometry::Display;
use crate::interrupt::Interrupt;
use crate::platform::{CaptureMethod, CaptureStream, CapturedFrame, FrameReceiver, Platform};

/// The capture keeps running this long after the last call, so an agent's next step does not wait for it to start
/// again; then it stops, and with it the system's recording indicator.
const LINGER: Duration = Duration::from_secs(10);
/// How long the screen must have been still after injected input before its picture is checked.
const RECHECK_AFTER: Duration = Duration::from_millis(100);

pub(crate) struct ScreenFeed {
    platform: Arc<dyn Platform>,
    frames: Arc<Frames>,
    capture: Mutex<Capture>,
    linger: Duration,
    recheck: Mutex<Recheck>,
    /// Held while a check runs, so that a waiting answer gets the checked picture.
    checking: Mutex<()>,
}

#[derive(Default)]
struct Recheck {
    /// The latest injected input that no check has followed yet.
    input_at: Option<Instant>,
    /// Whether a thread waits for the screen to be still and then checks.
    scheduled: bool,
}

#[derive(Default)]
struct Capture {
    stream: Option<(Box<dyn CaptureStream>, Display)>,
    viewer: bool,
    calls: u32,
    last_call_end: Option<Instant>,
}

impl Capture {
    fn in_use(&self, linger: Duration) -> bool {
        self.viewer
            || self.calls > 0
            || self.last_call_end.is_some_and(|end| end.elapsed() < linger)
    }
}

/// Where the platform delivers frames.
struct Frames {
    newest: Mutex<Newest>,
    arrived: Condvar,
    viewer: Mutex<Option<FrameSink>>,
    clock: Arc<dyn Clock>,
}

#[derive(Default)]
struct Newest {
    frame: Option<Arc<dyn CapturedFrame>>,
    changed_at: Option<Instant>,
    /// When the newest frame arrived, in real time: the recheck waits for a still screen also under a test's clock.
    arrived_at: Option<Instant>,
}

impl FrameReceiver for Frames {
    fn receive(&self, frame: Arc<dyn CapturedFrame>) {
        let viewer = self.viewer.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(sink) = &*viewer {
            sink.push(&frame.frame());
        }
        let mut newest = self.newest.lock().unwrap_or_else(PoisonError::into_inner);
        self.make_newest(&mut newest, frame);
    }
}

impl Frames {
    fn make_newest(&self, newest: &mut Newest, frame: Arc<dyn CapturedFrame>) {
        // When the change was on the display, if the system says, rather than when it arrived here.
        newest.changed_at = Some(frame.displayed_at().unwrap_or_else(|| self.clock.now()));
        newest.arrived_at = Some(Instant::now());
        newest.frame = Some(frame);
        self.arrived.notify_all();
    }

    /// Delivers `picture` as a change of the whole screen when it differs from `compared`, as long as that is still
    /// the newest frame: a frame that arrived meanwhile is newer than the picture.
    fn replace_if_changed(
        &self,
        compared: &Arc<dyn CapturedFrame>,
        picture: Arc<dyn CapturedFrame>,
    ) {
        let viewer = self.viewer.lock().unwrap_or_else(PoisonError::into_inner);
        let mut newest = self.newest.lock().unwrap_or_else(PoisonError::into_inner);
        let still_newest = newest
            .frame
            .as_ref()
            .is_some_and(|frame| Arc::ptr_eq(frame, compared));
        if !still_newest || same_pixels(&compared.frame(), &picture.frame()) {
            return;
        }
        if let Some(sink) = &*viewer {
            sink.push(&Frame {
                dirty: None,
                ..picture.frame()
            });
        }
        self.make_newest(&mut newest, picture);
    }
}

fn same_pixels(a: &Frame<'_>, b: &Frame<'_>) -> bool {
    let row_bytes = a.width as usize * 4;
    (a.width, a.height) == (b.width, b.height)
        && a.bgra
            .chunks(a.stride)
            .zip(b.bgra.chunks(b.stride))
            .take(a.height as usize)
            .all(|(row_a, row_b)| row_a[..row_bytes] == row_b[..row_bytes])
}

impl ScreenFeed {
    pub fn new(platform: Arc<dyn Platform>) -> Arc<Self> {
        Self::with(platform, LINGER, Arc::new(SystemClock))
    }

    /// A feed that keeps capturing `linger` after the last call and times settling with `clock`.
    pub fn with(platform: Arc<dyn Platform>, linger: Duration, clock: Arc<dyn Clock>) -> Arc<Self> {
        let frames = Frames {
            newest: Mutex::default(),
            arrived: Condvar::new(),
            viewer: Mutex::default(),
            clock,
        };
        Arc::new(Self {
            platform,
            frames: Arc::new(frames),
            capture: Mutex::default(),
            linger,
            recheck: Mutex::default(),
            checking: Mutex::new(()),
        })
    }

    pub fn start_viewer(&self, sink: FrameSink) -> Result<()> {
        *self
            .frames
            .viewer
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(sink);
        let mut capture = self.lock();
        capture.viewer = true;
        self.ensure_stream(&mut capture)?;
        if let Some(frame) = self.newest_frame() {
            // A running capture only sends changes, so the new viewer gets the whole screen once.
            let whole = Frame {
                dirty: None,
                ..frame.frame()
            };
            if let Some(sink) = &*self
                .frames
                .viewer
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
            {
                sink.push(&whole);
            }
        }
        Ok(())
    }

    pub fn stop_viewer(self: &Arc<Self>) {
        *self
            .frames
            .viewer
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = None;
        self.lock().viewer = false;
        self.stop_if_unused();
    }

    /// Keeps the capture running until the returned value is dropped, and some time after.
    pub fn begin_call(self: &Arc<Self>) -> Result<FeedUse> {
        let mut capture = self.lock();
        let display = self.ensure_stream(&mut capture)?;
        capture.calls += 1;
        Ok(FeedUse {
            feed: Arc::downgrade(self),
            display,
        })
    }

    /// Notes that input is being injected: once the screen was still for [`RECHECK_AFTER`] after it, its picture is
    /// checked once.
    pub fn input_injected(self: &Arc<Self>) {
        let mut recheck = self.recheck.lock().unwrap_or_else(PoisonError::into_inner);
        recheck.input_at = Some(Instant::now());
        if !mem::replace(&mut recheck.scheduled, true) {
            let feed = Arc::clone(self);
            thread::spawn(move || feed.recheck_when_still());
        }
    }

    /// The screen now, for an agent's answer: the newest frame, or a picture taken now when that differs from it.
    /// Waits up to `timeout` for the first frame after the capture started.
    pub fn current_frame(
        &self,
        timeout: Duration,
        interrupt: &Interrupt,
    ) -> Result<Arc<dyn CapturedFrame>> {
        self.first_frame(timeout, interrupt)?;
        let _checking = self.checking.lock().unwrap_or_else(PoisonError::into_inner);
        self.take_pending_input();
        self.compare_with_picture()?;
        self.newest_frame().ok_or(DeviceError::NoPicture(timeout))
    }

    /// Waits up to `timeout` for the first frame after the capture started.
    fn first_frame(&self, timeout: Duration, interrupt: &Interrupt) -> Result<()> {
        let deadline = Instant::now() + timeout;
        loop {
            interrupt.check()?;
            let newest = self
                .frames
                .newest
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if newest.frame.is_some() {
                return Ok(());
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(DeviceError::NoPicture(timeout));
            }
            drop(
                self.frames
                    .arrived
                    .wait_timeout(newest, left.min(Duration::from_millis(50)))
                    .unwrap_or_else(PoisonError::into_inner),
            );
        }
    }

    /// Waits until no frame arrived for `rule.quiet`, counting from now, but not longer than `rule.longest`.
    pub fn wait_settled(
        &self,
        rule: SettleRule,
        interrupt: &Interrupt,
    ) -> Result<Settled, StopReason> {
        let clock = &self.frames.clock;
        let since = clock.now();
        let deadline = since + rule.longest;
        loop {
            interrupt.check()?;
            let changed_at = self
                .frames
                .newest
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .changed_at;
            let quiet_until = changed_at.map_or(since, |changed| changed.max(since)) + rule.quiet;
            let now = clock.now();
            if now >= quiet_until {
                return Ok(Settled::Quiet);
            }
            if now >= deadline {
                return Ok(Settled::StillChanging);
            }
            clock.sleep(quiet_until.min(deadline) - now, interrupt)?;
        }
    }

    /// How the running capture works; `None` when nothing is captured.
    pub fn capture_method(&self) -> Option<CaptureMethod> {
        self.lock()
            .stream
            .as_ref()
            .map(|(stream, _)| stream.method())
    }

    fn recheck_when_still(&self) {
        while let Some(due) = self.recheck_due() {
            let wait = due.saturating_duration_since(Instant::now());
            if !wait.is_zero() {
                thread::sleep(wait);
                continue;
            }
            let _checking = self.checking.lock().unwrap_or_else(PoisonError::into_inner);
            if self.take_pending_input() {
                // A failed check leaves the stream's own frames, as without it; an agent's answer fails instead.
                self.compare_with_picture().ok();
            }
        }
    }

    /// When the pending check is due: [`RECHECK_AFTER`] after the later of the input and the newest frame. `None`, and
    /// no longer scheduled, when no check is pending.
    fn recheck_due(&self) -> Option<Instant> {
        let mut recheck = self.recheck.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(input_at) = recheck.input_at else {
            recheck.scheduled = false;
            return None;
        };
        let arrived_at = self
            .frames
            .newest
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .arrived_at;
        Some(arrived_at.map_or(input_at, |arrived| arrived.max(input_at)) + RECHECK_AFTER)
    }

    /// Whether input was injected since the last check; the next check covers it. Called before the picture is
    /// taken, so that input injected meanwhile gets a check of its own.
    fn take_pending_input(&self) -> bool {
        self.recheck
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .input_at
            .take()
            .is_some()
    }

    /// Compares the newest frame with a picture taken now, and makes the picture the newest frame when they differ.
    fn compare_with_picture(&self) -> Result<()> {
        let Some(compared) = self.newest_frame() else {
            return Ok(());
        };
        let picture = match &self.lock().stream {
            Some((stream, _)) => stream.picture_now()?,
            None => None,
        };
        if let Some(picture) = picture {
            self.frames.replace_if_changed(&compared, picture);
        }
        Ok(())
    }

    fn newest_frame(&self) -> Option<Arc<dyn CapturedFrame>> {
        self.frames
            .newest
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .frame
            .clone()
    }

    fn ensure_stream(&self, capture: &mut Capture) -> Result<Display> {
        if let Some((_, display)) = &capture.stream {
            return Ok(*display);
        }
        let display = self.platform.display()?;
        let receiver: Arc<dyn FrameReceiver> = Arc::clone(&self.frames) as _;
        capture.stream = Some((self.platform.start_capture(&display, receiver)?, display));
        Ok(display)
    }

    fn end_call(self: &Arc<Self>) {
        {
            let mut capture = self.lock();
            capture.calls -= 1;
            capture.last_call_end = Some(Instant::now());
        }
        let feed = Arc::downgrade(self);
        let linger = self.linger;
        thread::spawn(move || {
            thread::sleep(linger);
            if let Some(feed) = feed.upgrade() {
                feed.stop_if_unused();
            }
        });
    }

    fn stop_if_unused(&self) {
        let stream = {
            let mut capture = self.lock();
            if capture.in_use(self.linger) {
                return;
            }
            *self
                .frames
                .newest
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = Newest::default();
            capture.stream.take()
        };
        // Stopping waits for the platform's frame thread, which may be inside `Frames::receive`.
        drop(stream);
    }

    fn lock(&self) -> MutexGuard<'_, Capture> {
        self.capture.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// A call's use of the capture.
pub(crate) struct FeedUse {
    feed: Weak<ScreenFeed>,
    /// The display being captured, which the call's coordinates refer to.
    pub display: Display,
}

impl Drop for FeedUse {
    fn drop(&mut self) {
        if let Some(feed) = self.feed.upgrade() {
            feed.end_call();
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SettleRule {
    pub quiet: Duration,
    pub longest: Duration,
}

impl SettleRule {
    /// From the contract: no change for 80 ms, waiting at most 1200 ms.
    pub const STANDARD: SettleRule = SettleRule {
        quiet: Duration::from_millis(80),
        longest: Duration::from_millis(1200),
    };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Settled {
    Quiet,
    StillChanging,
}
