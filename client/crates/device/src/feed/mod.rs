//! One capture of the shared display, used by a viewer (frames go on to core) and by agent calls (the newest frame
//! becomes the answer's picture, and changes tell when the screen settled).
//!
//! ScreenCaptureKit at times delivers no frame for a change on a still screen until something else changes; viewer
//! and agent would go on seeing a picture that is no longer there. So the newest frame is compared with a picture
//! taken apart from the capture (`CaptureStream::picture_now`) once after injected input, when the screen was still
//! for [`RECHECK_AFTER`], and before every agent answer. While a viewer watches, small pictures
//! (`CaptureStream::small_picture`) are taken at the pace of `glance::GlancePace`; when one differs from the one before
//! and no frame explains it, the full comparison runs. Taking a picture also makes ScreenCaptureKit's stream deliver
//! what it missed. A change the stream missed thus reaches a viewer who only watches within [`glance::MAX_GAP`] (3 s),
//! usually soon after the stream stalls; after injected input within about [`RECHECK_AFTER`] of a still screen; and
//! an agent's answer always shows the screen as it is.
mod glance;
mod stream;

use std::mem;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError, Weak};
use std::thread;
use std::time::{Duration, Instant};

use agenthub_core::host::FrameSink;
use agenthub_core::screen::Frame;

use crate::clock::{Clock, SystemClock};
use crate::compare::changed_tiles;
use crate::error::{DeviceError, Result, StopReason};
use crate::geometry::Display;
use crate::interrupt::Interrupt;
use crate::platform::{CaptureMethod, CapturedFrame, Platform};
use stream::Running;

/// The capture keeps running this long after the last call, so an agent's next step does not wait for it to start
/// again; then it stops, and with it the system's recording indicator.
const LINGER: Duration = Duration::from_secs(10);
/// How long the screen must have been still after injected input before its picture is checked.
const RECHECK_AFTER: Duration = Duration::from_millis(100);
pub(crate) struct ScreenFeed {
    /// This feed, for the streams it starts to report back to.
    me: Weak<ScreenFeed>,
    platform: Arc<dyn Platform>,
    frames: Arc<Frames>,
    capture: Mutex<Capture>,
    linger: Duration,
    recheck: Mutex<Recheck>,
    /// Held while a check runs, so that a waiting answer gets the checked picture.
    checking: Mutex<()>,
    /// Counts the viewers started and stopped; a glancing thread ends when it changed since its own viewer started.
    viewer_generation: AtomicU64,
    /// Set by injected input, for the glancing thread.
    input_since_glance: AtomicBool,
    /// Called when the capture ended for good while in use.
    capture_ended: OnceLock<Box<dyn Fn(CaptureEnded) + Send + Sync>>,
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
    stream: Option<Running>,
    next_stream_id: u64,
    /// Viewers started and not yet stopped. Counted, because a viewer who reconnects at once may start before the
    /// stop of their previous session arrives. `DeviceHost` names no viewer, so when core stops twice for one start
    /// (the viewer left while the capture was starting) and another viewer started in between, that viewer gets no
    /// pictures until they reconnect; nothing keeps capturing for nobody.
    viewers: u32,
    calls: u32,
    last_call_end: Option<Instant>,
    /// The stream failed and was started again; a second failure is not retried until the capture stopped.
    restarted_after_failure: bool,
    /// Starts tried for a watching viewer whose capture was lost.
    starts_for_viewer: u32,
}

impl Capture {
    fn in_use(&self, linger: Duration) -> bool {
        self.viewers > 0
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
    /// Whether the stream reported a stall since the last small picture.
    stalled: AtomicBool,
    /// The stream whose frames count; 0 when none runs.
    current_stream: AtomicU64,
    /// The capture restarted on another display, and no picture of it reached the viewer yet.
    awaiting_new_display: AtomicBool,
    /// Every frame received, for the live tests to check that nothing arrives once the capture should have stopped.
    #[cfg(test)]
    received: AtomicU64,
}

#[derive(Default)]
struct Newest {
    frame: Option<Arc<dyn CapturedFrame>>,
    changed_at: Option<Instant>,
    /// When the newest frame arrived, in real time: the recheck waits for a still screen also under a test's clock.
    arrived_at: Option<Instant>,
    /// Frames so far, including pictures that replaced the stream's frame.
    arrivals: u64,
}

impl Frames {
    /// Takes a frame of the stream `stream`, unless another stream replaced it.
    fn receive(&self, stream: u64, frame: Arc<dyn CapturedFrame>) {
        #[cfg(test)]
        self.received.fetch_add(1, Ordering::Relaxed);
        // Under the viewer's lock, which a stream's start holds while it changes the current stream.
        let viewer = self.viewer.lock().unwrap_or_else(PoisonError::into_inner);
        if self.current_stream.load(Ordering::SeqCst) != stream {
            return;
        }
        if let Some(sink) = &*viewer {
            sink.push(&frame.frame());
        }
        self.awaiting_new_display.store(false, Ordering::SeqCst);
        let mut newest = self.newest.lock().unwrap_or_else(PoisonError::into_inner);
        self.make_newest(&mut newest, frame);
    }

    fn make_newest(&self, newest: &mut Newest, frame: Arc<dyn CapturedFrame>) {
        // When the change was on the display, if the system says, rather than when it arrived here.
        newest.changed_at = Some(frame.displayed_at().unwrap_or_else(|| self.clock.now()));
        newest.arrived_at = Some(Instant::now());
        newest.arrivals += 1;
        newest.frame = Some(frame);
        self.arrived.notify_all();
    }

    /// Delivers `picture` as a change of the tiles in which it differs from `compared`, as long as that is still the
    /// newest frame: a frame that arrived meanwhile is newer than the picture.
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
        if !still_newest {
            return;
        }
        let changed = changed_tiles(&compared.frame(), &picture.frame());
        if changed.is_empty() {
            return;
        }
        if let Some(sink) = &*viewer {
            sink.push(&Frame {
                dirty: Some(&changed),
                ..picture.frame()
            });
        }
        self.make_newest(&mut newest, picture);
    }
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
            stalled: AtomicBool::new(false),
            current_stream: AtomicU64::new(0),
            awaiting_new_display: AtomicBool::new(false),
            #[cfg(test)]
            received: AtomicU64::new(0),
        };
        Arc::new_cyclic(|me| Self {
            me: me.clone(),
            platform,
            frames: Arc::new(frames),
            capture: Mutex::default(),
            linger,
            recheck: Mutex::default(),
            checking: Mutex::new(()),
            viewer_generation: AtomicU64::new(0),
            input_since_glance: AtomicBool::new(false),
            capture_ended: OnceLock::new(),
        })
    }

    /// Calls `ended` when the capture ended for good while in use; set once, by the host.
    pub fn when_capture_ended(&self, ended: impl Fn(CaptureEnded) + Send + Sync + 'static) {
        // Set once, right after the feed was made; a second call would be a wiring mistake and is ignored.
        self.capture_ended.set(Box::new(ended)).ok();
    }

    fn tell_capture_ended(&self, ended: CaptureEnded) {
        if let Some(tell) = self.capture_ended.get() {
            tell(ended);
        }
    }

    pub fn start_viewer(self: &Arc<Self>, sink: FrameSink) -> Result<()> {
        *self
            .frames
            .viewer
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(sink);
        let mut capture = self.lock();
        if let Err(error) = self.ensure_stream(&mut capture) {
            // Nobody watches a capture that did not start: a later call's capture must not run on for them.
            if capture.viewers == 0 {
                *self
                    .frames
                    .viewer
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner) = None;
            }
            return Err(error);
        }
        capture.viewers += 1;
        capture.starts_for_viewer = 0;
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
        let generation = self.viewer_generation.fetch_add(1, Ordering::SeqCst) + 1;
        let feed = Arc::clone(self);
        thread::spawn(move || feed.glance_while_watched(generation));
        Ok(())
    }

    pub fn stop_viewer(self: &Arc<Self>) {
        {
            // Under the capture's lock, so that a viewer still starting counts as started before this ends it.
            let mut capture = self.lock();
            capture.viewers = capture.viewers.saturating_sub(1);
            if capture.viewers > 0 {
                return;
            }
            self.forget_viewers(&mut capture);
        }
        self.stop_if_unused();
    }

    /// Keeps the capture running until the returned value is dropped, and some time after.
    pub fn begin_call(self: &Arc<Self>) -> Result<FeedUse> {
        let mut capture = self.lock();
        let (display, display_changed) = self.ensure_stream(&mut capture)?;
        capture.calls += 1;
        Ok(FeedUse {
            feed: Arc::downgrade(self),
            display,
            display_changed,
        })
    }

    /// Notes that input is being injected: once the screen was still for [`RECHECK_AFTER`] after it, its picture is
    /// checked once.
    pub fn input_injected(self: &Arc<Self>) {
        self.input_since_glance.store(true, Ordering::Relaxed);
        let mut recheck = self.recheck.lock().unwrap_or_else(PoisonError::into_inner);
        recheck.input_at = Some(Instant::now());
        if !mem::replace(&mut recheck.scheduled, true) {
            let feed = Arc::clone(self);
            thread::spawn(move || feed.recheck_when_still());
        }
    }

    /// The screen now, for an agent's answer: a picture taken now where the platform takes them, else the newest
    /// frame. Waits up to `timeout` for the first frame after the capture started.
    pub fn current_frame(
        &self,
        timeout: Duration,
        interrupt: &Interrupt,
    ) -> Result<Arc<dyn CapturedFrame>> {
        self.first_frame(timeout, interrupt)?;
        let _checking = self.checking.lock().unwrap_or_else(PoisonError::into_inner);
        self.take_pending_input();
        match self.compare_with_picture()? {
            Some(picture) => Ok(picture),
            None => self.newest_frame().ok_or(DeviceError::NoPicture(timeout)),
        }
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
            .map(|running| running.stream.method())
    }

    fn recheck_when_still(&self) {
        #[cfg(test)]
        let _running = crate::background::Running::start();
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
    /// Returns the picture, when the platform takes them.
    fn compare_with_picture(&self) -> Result<Option<Arc<dyn CapturedFrame>>> {
        let Some(compared) = self.newest_frame() else {
            return Ok(None);
        };
        let picture = match &self.lock().stream {
            Some(running) => running.stream.picture_now()?,
            None => None,
        };
        if let Some(picture) = &picture {
            self.frames
                .replace_if_changed(&compared, Arc::clone(picture));
        }
        Ok(picture)
    }

    /// How many frames arrived so far.
    fn arrivals(&self) -> u64 {
        self.frames
            .newest
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .arrivals
    }

    /// Every frame received, for the Mac's live tests.
    #[cfg(all(test, target_os = "macos"))]
    pub fn frames_received(&self) -> u64 {
        self.frames.received.load(Ordering::Relaxed)
    }

    fn newest_frame(&self) -> Option<Arc<dyn CapturedFrame>> {
        self.frames
            .newest
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .frame
            .clone()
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
            capture.restarted_after_failure = false;
            capture.starts_for_viewer = 0;
            capture.stream.take()
        };
        // Stopping waits for the platform's frame thread, which may be inside `Frames::receive`; a frame that
        // arrived meanwhile is forgotten with the others, unless a new capture started.
        drop(stream);
        self.forget_frames_if_stopped();
    }

    fn lock(&self) -> MutexGuard<'_, Capture> {
        self.capture.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Why the capture ended for good while in use; the viewers are gone from the feed by then.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CaptureEnded {
    /// The person stopped it with the system's own control (macOS's Stop Sharing): end viewing and stop the agents.
    StoppedByPerson,
    /// It could not be started again, or the permission to capture is gone: end viewing.
    Lost,
}

/// A call's use of the capture.
pub(crate) struct FeedUse {
    feed: Weak<ScreenFeed>,
    /// The display being captured, which the call's coordinates refer to.
    pub display: Display,
    /// The capture had to start again because the display changed since the last call or input.
    pub display_changed: bool,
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
