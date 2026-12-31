//! One capture of the shared display, used by a viewer (frames go on to core) and by agent calls (the newest frame
//! becomes the answer's picture, and changes tell when the screen settled).
//!
//! ScreenCaptureKit at times delivers no frame for a change on a still screen until something else changes; viewer
//! and agent would go on seeing a picture that is no longer there. So the newest frame is compared with a picture
//! taken apart from the capture (`CaptureStream::picture_now`) once after injected input, when the screen was still
//! for [`RECHECK_AFTER`], and before every agent answer. While a viewer watches a still screen, small pictures
//! (`CaptureStream::small_picture`) are taken at [`FIRST_GLANCES`] after the newest frame, then every [`GLANCE_EVERY`],
//! and every [`GLANCE_EVERY_WHEN_STILL`] once the screen was still for [`STILL_FOR`]; when one differs from the one
//! before and no frame explains it, the full comparison runs.
use std::mem;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, Weak};
use std::thread;
use std::time::{Duration, Instant};

use agenthub_core::host::FrameSink;
use agenthub_core::screen::Frame;

use crate::clock::{Clock, SystemClock};
use crate::compare::changed_tiles;
use crate::error::{DeviceError, Result, StopReason};
use crate::geometry::Display;
use crate::interrupt::Interrupt;
use crate::platform::{CaptureMethod, CaptureStream, CapturedFrame, FrameReceiver, Platform};

/// The capture keeps running this long after the last call, so an agent's next step does not wait for it to start
/// again; then it stops, and with it the system's recording indicator.
const LINGER: Duration = Duration::from_secs(10);
/// How long the screen must have been still after injected input before its picture is checked.
const RECHECK_AFTER: Duration = Duration::from_millis(100);
/// While a viewer watches, the small pictures taken this long after the newest frame …
const FIRST_GLANCES: [Duration; 2] = [Duration::from_millis(100), Duration::from_millis(300)];
/// … then at this interval …
const GLANCE_EVERY: Duration = Duration::from_secs(1);
/// … until the screen has been still this long, …
const STILL_FOR: Duration = Duration::from_secs(10);
/// … and from then on at this one.
const GLANCE_EVERY_WHEN_STILL: Duration = Duration::from_secs(3);
/// Taking a picture apart from the stream makes it deliver a frame of what it missed, within this time.
const BROUGHT_WITHIN: Duration = Duration::from_millis(100);
/// The longest the glancing thread sleeps before it looks whether the viewer is still there.
const VIEWER_CHECK: Duration = Duration::from_millis(100);

pub(crate) struct ScreenFeed {
    platform: Arc<dyn Platform>,
    frames: Arc<Frames>,
    capture: Mutex<Capture>,
    linger: Duration,
    recheck: Mutex<Recheck>,
    /// Held while a check runs, so that a waiting answer gets the checked picture.
    checking: Mutex<()>,
    /// Counts the viewers started and stopped; a glancing thread ends when it changed since its own viewer started.
    viewer_generation: AtomicU64,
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
    /// Frames so far, including pictures that replaced the stream's frame.
    arrivals: u64,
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
        };
        Arc::new(Self {
            platform,
            frames: Arc::new(frames),
            capture: Mutex::default(),
            linger,
            recheck: Mutex::default(),
            checking: Mutex::new(()),
            viewer_generation: AtomicU64::new(0),
        })
    }

    pub fn start_viewer(self: &Arc<Self>, sink: FrameSink) -> Result<()> {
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
        let generation = self.viewer_generation.fetch_add(1, Ordering::SeqCst) + 1;
        let feed = Arc::clone(self);
        thread::spawn(move || feed.glance_while_watched(generation));
        Ok(())
    }

    pub fn stop_viewer(self: &Arc<Self>) {
        *self
            .frames
            .viewer
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = None;
        self.viewer_generation.fetch_add(1, Ordering::SeqCst);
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
    /// Returns the picture, when the platform takes them.
    fn compare_with_picture(&self) -> Result<Option<Arc<dyn CapturedFrame>>> {
        let Some(compared) = self.newest_frame() else {
            return Ok(None);
        };
        let picture = match &self.lock().stream {
            Some((stream, _)) => stream.picture_now()?,
            None => None,
        };
        if let Some(picture) = &picture {
            self.frames
                .replace_if_changed(&compared, Arc::clone(picture));
        }
        Ok(picture)
    }

    /// Glances at the screen while the viewer of `generation` watches; see the module documentation.
    fn glance_while_watched(&self, generation: u64) {
        let mut glances = Glances::default();
        while self.viewer_generation.load(Ordering::SeqCst) == generation {
            let (arrived_at, arrivals) = self.newest_arrival();
            let wait = glances
                .next_at(arrived_at, arrivals)
                .saturating_duration_since(Instant::now());
            if wait.is_zero() {
                self.glance(&mut glances, arrivals);
            } else {
                thread::sleep(wait.min(VIEWER_CHECK));
            }
        }
    }

    /// Takes a small picture, and runs the full comparison when it differs from the last one while no frame
    /// arrived in between: a change the stream did not report.
    fn glance(&self, glances: &mut Glances, arrivals: u64) {
        let started = Instant::now();
        let small = match &self.lock().stream {
            Some((stream, _)) => stream.small_picture(),
            None => return,
        };
        // A glance that fails is like none: the stream's own frames remain.
        let Ok(Some(small)) = small else {
            glances.taken(None, arrivals, started);
            return;
        };
        if glances.is_unexplained(&small, arrivals) {
            let _checking = self.checking.lock().unwrap_or_else(PoisonError::into_inner);
            self.compare_with_picture().ok();
        }
        glances.taken(Some(small), arrivals, started);
    }

    /// When the newest frame arrived, and how many frames did so far.
    fn newest_arrival(&self) -> (Option<Instant>, u64) {
        let newest = self
            .frames
            .newest
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        (newest.arrived_at, newest.arrivals)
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

/// The small pictures taken while a viewer watches.
#[derive(Default)]
struct Glances {
    last: Option<Arc<dyn CapturedFrame>>,
    /// The frames that had arrived when the last picture was taken.
    arrivals_at_last: u64,
    last_started: Option<Instant>,
    /// The frames the schedule has seen, and when the newest of them that restarted it arrived.
    frames_seen: u64,
    frame_at: Option<Instant>,
    /// Pictures taken since that frame.
    since_frame: usize,
}

impl Glances {
    /// When the next picture is due, given the newest frame's arrival and the frames so far. A frame that the last
    /// picture made the stream deliver does not restart the schedule: on a still screen that would repeat for ever.
    fn next_at(&mut self, arrived_at: Option<Instant>, arrivals: u64) -> Instant {
        if arrivals != self.frames_seen {
            self.frames_seen = arrivals;
            if !self.brought_by_last(arrived_at) {
                self.frame_at = arrived_at;
                self.since_frame = 0;
            }
        }
        let first = self
            .frame_at
            .zip(FIRST_GLANCES.get(self.since_frame))
            .map(|(arrived, after)| arrived + *after);
        match (first, self.last_started) {
            (Some(due), _) => due,
            (None, Some(last)) => last + self.interval_after(last),
            (None, None) => Instant::now(),
        }
    }

    fn interval_after(&self, last: Instant) -> Duration {
        let still_for = self
            .frame_at
            .map_or(Duration::MAX, |frame| last.saturating_duration_since(frame));
        if still_for >= STILL_FOR {
            GLANCE_EVERY_WHEN_STILL
        } else {
            GLANCE_EVERY
        }
    }

    fn brought_by_last(&self, arrived_at: Option<Instant>) -> bool {
        match (self.last_started, arrived_at) {
            (Some(started), Some(arrived)) => {
                arrived >= started && arrived < started + BROUGHT_WITHIN
            }
            _ => false,
        }
    }

    /// Whether `small` shows a change that no frame since the last picture accounts for.
    fn is_unexplained(&self, small: &Arc<dyn CapturedFrame>, arrivals: u64) -> bool {
        arrivals == self.arrivals_at_last
            && self
                .last
                .as_ref()
                .is_some_and(|last| !changed_tiles(&last.frame(), &small.frame()).is_empty())
    }

    /// Notes a picture started at `started`, when `arrivals` frames had arrived.
    fn taken(&mut self, small: Option<Arc<dyn CapturedFrame>>, arrivals: u64, started: Instant) {
        self.last = small;
        self.arrivals_at_last = arrivals;
        self.last_started = Some(started);
        self.since_frame += 1;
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

#[cfg(test)]
mod tests {
    use super::*;

    const MS: Duration = Duration::from_millis(1);

    /// Takes the pictures `Glances` asks for until `until`, with no frame after the one at `frame_at`; returns
    /// their times as milliseconds after that frame.
    fn schedule(glances: &mut Glances, frame_at: Instant, until: Duration) -> Vec<u128> {
        let mut taken = Vec::new();
        loop {
            let due = glances.next_at(Some(frame_at), 1);
            if due > frame_at + until {
                return taken;
            }
            glances.taken(None, 1, due);
            taken.push((due - frame_at).as_millis());
        }
    }

    #[test]
    fn a_still_screen_is_glanced_at_ever_less_often() {
        let frame_at = Instant::now();
        let taken = schedule(&mut Glances::default(), frame_at, Duration::from_secs(17));
        assert_eq!(
            taken,
            vec![
                100, 300, 1300, 2300, 3300, 4300, 5300, 6300, 7300, 8300, 9300, 10300, 13300, 16300
            ]
        );
    }

    #[test]
    fn a_frame_a_picture_brought_along_keeps_the_schedule_and_another_restarts_it() {
        let frame_at = Instant::now();
        let mut glances = Glances::default();
        schedule(&mut glances, frame_at, 300 * MS);
        let brought = frame_at + 320 * MS;
        assert_eq!(glances.next_at(Some(brought), 2), frame_at + 1300 * MS);
        let other = frame_at + 900 * MS;
        assert_eq!(glances.next_at(Some(other), 3), other + 100 * MS);
    }
}
