//! Tests against a real Mac desktop: they capture the screen, move the real pointer, press keys and read the
//! Accessibility API, all in a test window (`test_window.swift`) they open. They run only on a disposable Mac (the CI
//! runner), never on a person's computer: besides being ignored by default, each one refuses to start unless
//! `AGENTHUB_DEVICE_LIVE_TESTS=disposable-runner` is set.
//!
//!   AGENTHUB_DEVICE_LIVE_TESTS=disposable-runner \
//!     cargo test -p agenthub-device --lib mac::live_tests -- --ignored --test-threads=1 --nocapture
//!
//! One at a time, because they share the one pointer, keyboard focus and screen. They use only the permissions the
//! machine already has and print what they measured (and add it to the GitHub job summary when there is one).
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Condvar, LazyLock, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use agenthub_core::host::{CancelToken, FrameSink};
use agenthub_core::screen::{DEFAULT_QUALITY, Frame, Rect, ScreenEncoder};
use objc2_core_foundation::{CFBoolean, CFDictionary};
use objc2_core_graphics::{
    CGBeginDisplayConfiguration, CGCompleteDisplayConfiguration, CGConfigureDisplayWithDisplayMode,
    CGConfigureOption, CGDisplayConfigRef, CGDisplayCopyAllDisplayModes, CGDisplayCopyDisplayMode,
    CGDisplayMode, CGError, CGEvent, CGEventField, CGEventSource, CGEventSourceStateID,
    CGEventTapLocation, CGEventType, CGMainDisplayID, CGMouseButton, CGPreflightListenEventAccess,
    CGRestorePermanentDisplayConfiguration, kCGDisplayShowDuplicateLowResolutionModes,
};
use serde_json::Value;

use super::capture::{FrameCounts, MacCapture, PICTURES_TAKEN};
use super::display::main_display;
use super::elements::{element_at, focus, foreground, system_wide_focus};
use super::input::Injector;
use super::permissions;
use super::watch::EventTapWatch;
use super::{MacPlatform, instant_at_host_seconds};
use crate::clock::SystemClock;
use crate::compare::changed_tiles;
use crate::elements::Role;
use crate::error::DeviceError;
use crate::feed::{ScreenFeed, SettleRule};
use crate::geometry::{Display, OsPoint, OsRect, PxPoint, PxRect};
use crate::interrupt::Interrupt;
use crate::keys::KeyCode;
use crate::platform::{
    CaptureStream, CapturedFrame, FrameReceiver, KeyKind, MouseButton, OsInput, PersonInput,
    Platform,
};

const GATE: &str = "AGENTHUB_DEVICE_LIVE_TESTS";
const GATE_VALUE: &str = "disposable-runner";
const WAIT: Duration = Duration::from_secs(10);
const ROUNDS: usize = 7;
const WINDOW_NAME: &str = "agenthub-test-window";
const TYPED: &str = "Héllo 你好 👋";
/// kVK_Escape.
const ESCAPE_KEY: u16 = 0x35;

fn require_disposable_mac() {
    assert_eq!(
        std::env::var(GATE).as_deref(),
        Ok(GATE_VALUE),
        "refusing to run: these tests capture the screen and drive the real pointer and keyboard. Run them only on a \
         disposable Mac, with {GATE}={GATE_VALUE}"
    );
}

/// Prints a finding, and adds it to the GitHub job summary when running there.
fn report(line: String) {
    println!("{line}");
    if let Ok(summary) = std::env::var("GITHUB_STEP_SUMMARY") {
        let file = std::fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(summary);
        file.and_then(|mut f| writeln!(f, "- {line}"))
            .expect("the job summary is writable");
    }
}

fn milliseconds(durations: &mut [Duration]) -> String {
    durations.sort();
    let ms = |d: Duration| d.as_secs_f64() * 1000.0;
    format!(
        "median {:.1} ms, 90th percentile {:.1} ms, max {:.1} ms over {}",
        ms(durations[durations.len() / 2]),
        ms(durations[durations.len() * 9 / 10]),
        ms(durations[durations.len() - 1]),
        durations.len()
    )
}

// ---------------------------------------------------------------- the test window

/// The test window, built once per test run.
static TEST_WINDOW: LazyLock<PathBuf> = LazyLock::new(build_test_window);

fn build_test_window() -> PathBuf {
    let directory = std::env::temp_dir().join(format!("agenthub-live-{}", std::process::id()));
    std::fs::create_dir_all(&directory).expect("a temporary directory");
    let binary = directory.join(WINDOW_NAME);
    let source = concat!(env!("CARGO_MANIFEST_DIR"), "/src/mac/test_window.swift");
    let status = Command::new("xcrun")
        .args(["swiftc", "-Onone", "-o"])
        .arg(&binary)
        .arg(source)
        .status()
        .expect("xcrun runs");
    assert!(status.success(), "swiftc could not build the test window");
    binary
}

pub(super) struct TestWindow {
    child: Child,
    stdin: ChildStdin,
    events: Receiver<Value>,
    ready: Value,
}

impl TestWindow {
    pub(super) fn open() -> Self {
        let mut child = Command::new(&*TEST_WINDOW)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("the test window starts");
        let stdin = child.stdin.take().expect("piped stdin");
        let stdout = child.stdout.take().expect("piped stdout");
        let (send, events) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                let event = serde_json::from_str::<Value>(&line)
                    .unwrap_or_else(|_| panic!("the test window wrote {line:?}"));
                if send.send(event).is_err() {
                    return;
                }
            }
        });
        let mut window = Self {
            child,
            stdin,
            events,
            ready: Value::Null,
        };
        window.ready = window.next("ready");
        report(format!(
            "test window: key {}, app active {}, backing scale {}",
            window.ready["key"], window.ready["active"], window.ready["scale"]
        ));
        window
    }

    pub(super) fn command(&mut self, command: &str) {
        writeln!(self.stdin, "{command}").expect("the test window reads commands");
    }

    /// The next report of kind `ev`; earlier reports of other kinds are skipped.
    pub(super) fn next(&self, ev: &str) -> Value {
        let deadline = Instant::now() + WAIT;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let event = self
                .events
                .recv_timeout(left)
                .unwrap_or_else(|_| panic!("the test window did not report {ev:?} in time"));
            if event["ev"] == ev {
                return event;
            }
        }
    }

    fn skip_pending(&self) {
        while self.events.try_recv().is_ok() {}
    }

    pub(super) fn frame(&self, name: &str) -> OsRect {
        let numbers: Vec<f64> = self.ready[name]
            .as_array()
            .expect("a frame")
            .iter()
            .map(|n| n.as_f64().expect("a number"))
            .collect();
        OsRect {
            x: numbers[0],
            y: numbers[1],
            w: numbers[2],
            h: numbers[3],
        }
    }
}

impl Drop for TestWindow {
    fn drop(&mut self) {
        // The window may already be gone after a failed test; killing it is then a no-op.
        writeln!(self.stdin, "quit").ok();
        thread::sleep(Duration::from_millis(200));
        self.child.kill().ok();
        self.child.wait().ok();
    }
}

fn centre(rect: OsRect) -> OsPoint {
    OsPoint {
        x: rect.x + rect.w / 2.0,
        y: rect.y + rect.h / 2.0,
    }
}

fn assert_near(actual: &Value, expected: f64, what: &str) {
    let actual = actual
        .as_f64()
        .unwrap_or_else(|| panic!("{what} is a number"));
    assert!(
        (actual - expected).abs() <= 2.0,
        "{what}: {actual} instead of {expected}"
    );
}

// ---------------------------------------------------------------- recording frames

#[derive(Clone)]
struct Arrival {
    at: Instant,
    /// When the system says the frame was on the display.
    displayed: Option<Instant>,
    dirty: Option<Vec<Rect>>,
    width: u32,
    height: u32,
    /// The BGRA pixel at the recorder's probe, when one is set.
    probe: Option<[u8; 4]>,
}

#[derive(Default)]
struct Recorder {
    arrivals: Mutex<Vec<Arrival>>,
    arrived: Condvar,
    newest: Mutex<Option<Arc<dyn CapturedFrame>>>,
    /// A pixel (x, y) whose colour every arrival records.
    probe: Mutex<Option<(u32, u32)>>,
}

impl FrameReceiver for Recorder {
    fn receive(&self, frame: Arc<dyn CapturedFrame>) {
        let view = frame.frame();
        let probe = self
            .probe
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .map(|(x, y)| pixel(&*frame, x, y));
        let arrival = Arrival {
            at: Instant::now(),
            displayed: frame.displayed_at(),
            dirty: view.dirty.map(<[Rect]>::to_vec),
            width: view.width,
            height: view.height,
            probe,
        };
        *self.newest.lock().unwrap_or_else(PoisonError::into_inner) = Some(Arc::clone(&frame));
        self.arrivals
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(arrival);
        self.arrived.notify_all();
    }
}

/// The BGRA pixel at (x, y).
pub(super) fn pixel(frame: &dyn CapturedFrame, x: u32, y: u32) -> [u8; 4] {
    let view = frame.frame();
    let at = y as usize * view.stride + x as usize * 4;
    [
        view.bgra[at],
        view.bgra[at + 1],
        view.bgra[at + 2],
        view.bgra[at + 3],
    ]
}

impl Recorder {
    fn count(&self) -> usize {
        self.arrivals
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }

    /// The first frame after the first `skip` ones that `matches`.
    fn wait_for(&self, skip: usize, matches: impl Fn(&Arrival) -> bool) -> Option<Arrival> {
        let deadline = Instant::now() + WAIT;
        let mut arrivals = self.arrivals.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            if let Some(found) = arrivals.iter().skip(skip).find(|a| matches(a)) {
                return Some(found.clone());
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return None;
            }
            arrivals = self
                .arrived
                .wait_timeout(arrivals, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    fn dirty_since(&self, skip: usize) -> Vec<Option<Vec<Rect>>> {
        let arrivals = self.arrivals.lock().unwrap_or_else(PoisonError::into_inner);
        arrivals
            .iter()
            .skip(skip)
            .map(|a| a.dirty.clone())
            .collect()
    }

    fn without_rectangles(&self) -> usize {
        let arrivals = self.arrivals.lock().unwrap_or_else(PoisonError::into_inner);
        arrivals
            .iter()
            .skip(1)
            .filter(|a| a.dirty.is_none())
            .count()
    }

    fn set_probe(&self, x: u32, y: u32) {
        *self.probe.lock().unwrap_or_else(PoisonError::into_inner) = Some((x, y));
    }

    fn newest(&self) -> Arc<dyn CapturedFrame> {
        self.newest
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
            .expect("a frame arrived")
    }
}

fn overlaps(rect: &Rect, area: PxRect) -> bool {
    let (left, top) = (area.x as u32, area.y as u32);
    rect.x < left + area.w
        && left < rect.x + rect.w
        && rect.y < top + area.h
        && top < rect.y + rect.h
}

/// The bounding box of the changed rectangles that touch `area`.
/// A frame without changed rectangles counts as changed everywhere.
fn changed_around(arrival: &Arrival, area: PxRect) -> Option<Rect> {
    let Some(dirty) = &arrival.dirty else {
        return Some(Rect {
            x: 0,
            y: 0,
            w: arrival.width,
            h: arrival.height,
        });
    };
    let touching: Vec<&Rect> = dirty.iter().filter(|r| overlaps(r, area)).collect();
    let first = touching.first()?;
    let (mut left, mut top, mut right, mut bottom) =
        (first.x, first.y, first.x + first.w, first.y + first.h);
    for r in touching {
        (left, top, right, bottom) = (
            left.min(r.x),
            top.min(r.y),
            right.max(r.x + r.w),
            bottom.max(r.y + r.h),
        );
    }
    Some(Rect {
        x: left,
        y: top,
        w: right - left,
        h: bottom - top,
    })
}

fn covers(outer: Rect, inner: PxRect) -> bool {
    let (x, y) = (inner.x as u32, inner.y as u32);
    outer.x <= x
        && outer.y <= y
        && outer.x + outer.w >= x + inner.w
        && outer.y + outer.h >= y + inner.h
}

fn start_capture(display: &Display) -> (MacCapture, Arc<Recorder>) {
    let recorder = Arc::new(Recorder::default());
    let capture = MacCapture::start(display, &[], Arc::clone(&recorder) as _)
        .expect("ScreenCaptureKit starts (is Screen Recording granted?)");
    let first = recorder.wait_for(0, |_| true).expect("a first frame");
    assert_eq!(
        (first.width, first.height),
        (display.size.width, display.size.height),
        "frames have the display's pixel size"
    );
    assert!(
        first.dirty.is_none(),
        "the first frame counts as wholly changed"
    );
    (capture, recorder)
}

// ---------------------------------------------------------------- capture

#[test]
#[ignore = "needs a disposable Mac desktop; see the module documentation"]
fn changed_rectangles_are_frame_pixels_around_the_change_and_capture_stops_when_dropped() {
    require_disposable_mac();
    let display = main_display().expect("the main display");
    let mut window = TestWindow::open();
    let (capture, recorder) = check_strip_changes(&display, &mut window);
    let stopping = Instant::now();
    drop(capture);
    report(format!(
        "stopping the capture took {:.1} ms",
        stopping.elapsed().as_secs_f64() * 1000.0
    ));
    let after_stop = recorder.count();
    window.command("flash");
    window.next("flashed");
    thread::sleep(Duration::from_millis(500));
    assert_eq!(
        recorder.count(),
        after_stop,
        "no frames arrive after the capture was dropped"
    );
}

#[test]
#[ignore = "needs a disposable Mac desktop; see the module documentation"]
fn changed_rectangles_are_frame_pixels_at_double_scale() {
    require_disposable_mac();
    let Some(_scaled) = OtherMode::double_scale() else {
        report("no mode with two pixels per point on this display: Retina scaling could not be tested here".into());
        return;
    };
    let display = main_display().expect("the main display");
    assert_eq!(
        display.scale, 2.0,
        "the display now has two pixels per point"
    );
    let mut window = TestWindow::open();
    check_strip_changes(&display, &mut window);
}

/// Flashes the strip several times and checks that the changed rectangles cover exactly it, in frame pixels.
fn check_strip_changes(display: &Display, window: &mut TestWindow) -> (MacCapture, Arc<Recorder>) {
    report(format!(
        "main display: {}x{} pixels at {} pixels per point",
        display.size.width, display.size.height, display.scale
    ));
    let (capture, recorder) = start_capture(display);
    thread::sleep(Duration::from_millis(500));
    let strip = display
        .rect_to_px(window.frame("strip"))
        .expect("the strip is on the main display");
    let mut encoder = ScreenEncoder::new(DEFAULT_QUALITY);
    encoder
        .encode(&recorder.newest().frame())
        .expect("the whole screen encodes");
    let (mut to_frame, mut to_encoded) = (Vec::new(), Vec::new());
    for round in 0..ROUNDS {
        thread::sleep(Duration::from_millis(150));
        let before = recorder.count();
        let flashed_at = Instant::now();
        window.command("flash");
        let arrival = recorder.wait_for(before, |a| {
            a.dirty
                .as_ref()
                .is_some_and(|_| changed_around(a, strip).is_some())
        });
        let arrival = arrival.unwrap_or_else(|| {
            panic!(
                "no frame with changed rectangles at the strip; frames since: {:?}",
                recorder.dirty_since(before)
            )
        });
        let around = changed_around(&arrival, strip).expect("rectangles touch the strip");
        assert!(
            covers(around, strip),
            "round {round}: the changed rectangles {around:?} do not cover the strip {strip:?}"
        );
        if round == 0 {
            report(format!(
                "strip {strip:?} (pixels); changed rectangles around it {around:?}, {:.2}x its area; all rectangles of that frame: {:?}",
                f64::from(around.w * around.h) / f64::from(strip.w * strip.h),
                arrival.dirty
            ));
        }
        to_frame.push(arrival.at - flashed_at);
        let encoding = Instant::now();
        encoder
            .encode(&recorder.newest().frame())
            .expect("the change encodes");
        to_encoded.push(arrival.at - flashed_at + encoding.elapsed());
    }
    report(format!(
        "change on screen to captured frame: {}",
        milliseconds(&mut to_frame)
    ));
    report(format!(
        "change on screen to encoded rectangles: {}",
        milliseconds(&mut to_encoded)
    ));
    report(format!(
        "frames without changed rectangles after the first: {}; ScreenCaptureKit: {}",
        recorder.without_rectangles(),
        describe_counts(capture.counts())
    ));
    (capture, recorder)
}

fn describe_counts(counts: &FrameCounts) -> String {
    let load = |n: &AtomicU32| n.load(Ordering::Relaxed);
    let [complete, idle, blank, suspended, started, stopped] =
        counts.by_status.each_ref().map(load);
    format!(
        "{complete} complete, {idle} idle, {blank} blank, {suspended} suspended, {started} started, {stopped} stopped; \
         {} unreadable, {} complete with an empty list of changed rectangles",
        load(&counts.unreadable),
        load(&counts.no_rectangles)
    )
}

#[test]
#[ignore = "needs a disposable Mac desktop; see the module documentation"]
fn pointer_moves_reach_frames_with_rectangles_around_the_pointer() {
    require_disposable_mac();
    let display = main_display().expect("the main display");
    let window = TestWindow::open();
    let (capture, recorder) = start_capture(&display);
    let strip = window.frame("strip");
    let mut injector = Injector::default();
    let mut problems = Vec::new();
    for step in 0..10 {
        thread::sleep(Duration::from_millis(150));
        let at = OsPoint {
            x: strip.x + 20.0 + 25.0 * f64::from(step),
            y: strip.y + strip.h / 2.0,
        };
        let pointer = display
            .rect_to_px(OsRect {
                x: at.x,
                y: at.y,
                w: 1.0,
                h: 1.0,
            })
            .expect("on the display");
        let before = recorder.count();
        injector
            .inject(&OsInput::Move(at))
            .expect("the pointer moves");
        // Other things change too (the menu bar clock), so any frame around the pointer counts.
        if recorder
            .wait_for(before, |a| changed_around(a, pointer).is_some())
            .is_none()
        {
            problems.push(format!(
                "step {step}: no frame's changed rectangles reached the pointer at {pointer:?}; frames since: {:?}",
                recorder.dirty_since(before)
            ));
        }
    }
    report(format!(
        "pointer moves: {} problems; ScreenCaptureKit: {}",
        problems.len(),
        describe_counts(capture.counts())
    ));
    assert!(problems.is_empty(), "{problems:#?}");
}

#[test]
#[ignore = "needs a disposable Mac desktop; see the module documentation"]
fn processor_time_while_an_animation_plays_with_and_without_a_frame_limit() {
    require_disposable_mac();
    let display = main_display().expect("the main display");
    let mut window = TestWindow::open();
    const SECONDS: u64 = 5;
    for limit in [None, Some(60)] {
        let recorder = Arc::new(Recorder::default());
        let capture = match limit {
            None => MacCapture::start(&display, &[], Arc::clone(&recorder) as _),
            Some(per_second) => {
                MacCapture::start_limited(&display, &[], Arc::clone(&recorder) as _, per_second)
            }
        }
        .expect("the capture starts");
        recorder.wait_for(0, |_| true).expect("a first frame");
        window.command("animate");
        window.next("animating");
        thread::sleep(Duration::from_millis(300));
        let (own, server, frames) = (
            own_processor_time(),
            processor_time_of("WindowServer"),
            recorder.count(),
        );
        thread::sleep(Duration::from_secs(SECONDS));
        let own = own_processor_time() - own;
        let server = processor_time_of("WindowServer") - server;
        let frames = recorder.count() - frames;
        window.command("still");
        window.next("still");
        drop(capture);
        let share = |time: Duration| 100.0 * time.as_secs_f64() / SECONDS as f64;
        report(format!(
            "animation, {}: {:.0} frames/s; this process {:.1} % of a core, WindowServer {:.1} %",
            limit.map_or("no frame limit".to_owned(), |n| format!(
                "at most {n} frames/s"
            )),
            frames as f64 / SECONDS as f64,
            share(own),
            share(server)
        ));
    }
}

/// Processor time this process used so far, user and system.
fn own_processor_time() -> Duration {
    // SAFETY: getrusage fills the zeroed struct it is given.
    let usage = unsafe {
        let mut usage: libc::rusage = std::mem::zeroed();
        libc::getrusage(libc::RUSAGE_SELF, &mut usage);
        usage
    };
    let time = |t: libc::timeval| {
        Duration::from_secs(t.tv_sec as u64) + Duration::from_micros(t.tv_usec as u64)
    };
    time(usage.ru_utime) + time(usage.ru_stime)
}

/// Processor time of the processes called `name`, as `ps` reports it (minutes:seconds.hundredths).
fn processor_time_of(name: &str) -> Duration {
    let output = Command::new("ps")
        .args(["-A", "-o", "time=,comm="])
        .output()
        .expect("ps runs");
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| line.trim().split_once(' '))
        .filter(|(_, command)| command.trim().rsplit('/').next() == Some(name))
        .map(|(time, _)| parse_ps_time(time))
        .sum()
}

fn parse_ps_time(time: &str) -> Duration {
    time.split(':').fold(Duration::ZERO, |total, part| {
        total * 60
            + Duration::from_secs_f64(
                part.parse::<f64>()
                    .unwrap_or_else(|_| panic!("ps time {time:?}")),
            )
    })
}

/// The main display in another mode, for this process only; macOS restores the mode when the process ends, and
/// dropping this restores it at once.
struct OtherMode;

impl OtherMode {
    /// The largest mode with two pixels per point.
    fn double_scale() -> Option<Self> {
        Self::switch(|mode| {
            CGDisplayMode::pixel_width(Some(mode)) == 2 * CGDisplayMode::width(Some(mode))
        })
    }

    /// The largest mode whose pixel size differs from the current one.
    fn other_size() -> Option<Self> {
        let current = CGDisplayCopyDisplayMode(CGMainDisplayID())?;
        let size = |mode: &CGDisplayMode| {
            (
                CGDisplayMode::pixel_width(Some(mode)),
                CGDisplayMode::pixel_height(Some(mode)),
            )
        };
        Self::switch(|mode| size(mode) != size(&current))
    }

    fn switch(wanted: impl Fn(&CGDisplayMode) -> bool) -> Option<Self> {
        let display = CGMainDisplayID();
        // SAFETY: the options dictionary holds a CFString key and a CFBoolean, as the call expects.
        let modes = unsafe {
            let options = CFDictionary::from_slices(
                &[kCGDisplayShowDuplicateLowResolutionModes],
                &[CFBoolean::new(true)],
            );
            CGDisplayCopyAllDisplayModes(display, Some(options.as_opaque()))?
        };
        let mode = (0..modes.count())
            .filter_map(|i| {
                // SAFETY: the array holds CGDisplayModes.
                let mode = unsafe { modes.value_at_index(i).cast::<CGDisplayMode>().as_ref() }?;
                wanted(mode).then_some(mode)
            })
            .max_by_key(|mode| CGDisplayMode::pixel_width(Some(mode)))?;
        report(format!(
            "switching to {}x{} points at {}x{} pixels for this process",
            CGDisplayMode::width(Some(mode)),
            CGDisplayMode::height(Some(mode)),
            CGDisplayMode::pixel_width(Some(mode)),
            CGDisplayMode::pixel_height(Some(mode))
        ));
        let mut config: CGDisplayConfigRef = std::ptr::null_mut();
        // SAFETY: a configuration begun, changed and completed here, for this process only.
        unsafe {
            assert_eq!(CGBeginDisplayConfiguration(&mut config), CGError::Success);
            assert_eq!(
                CGConfigureDisplayWithDisplayMode(config, display, Some(mode), None),
                CGError::Success
            );
            assert_eq!(
                CGCompleteDisplayConfiguration(config, CGConfigureOption::ForAppOnly),
                CGError::Success
            );
        }
        thread::sleep(Duration::from_secs(2));
        Some(Self)
    }
}

impl Drop for OtherMode {
    fn drop(&mut self) {
        CGRestorePermanentDisplayConfiguration();
    }
}

#[test]
#[ignore = "needs a disposable Mac desktop; see the module documentation"]
fn where_the_time_from_a_change_to_its_frame_goes() {
    require_disposable_mac();
    let display = main_display().expect("the main display");
    let refresh = CGDisplayCopyDisplayMode(CGMainDisplayID())
        .map(|mode| CGDisplayMode::refresh_rate(Some(&mode)));
    report(format!(
        "display refresh rate: {refresh:?} Hz (0 means the display does not say)"
    ));
    let mut window = TestWindow::open();
    let strip = display
        .rect_to_px(window.frame("strip"))
        .expect("the strip is on the main display");
    let recorder = Arc::new(Recorder::default());
    let starting = Instant::now();
    let capture =
        MacCapture::start(&display, &[], Arc::clone(&recorder) as _).expect("the capture starts");
    let started = starting.elapsed();
    recorder.wait_for(0, |_| true).expect("a first frame");
    report(format!(
        "starting took {:.1} ms, first frame {:.1} ms after the start",
        ms(started),
        ms(starting.elapsed())
    ));
    let (mut drawing, mut to_display, mut delivery, mut total) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for _ in 0..ROUNDS * 2 {
        thread::sleep(Duration::from_millis(137));
        let before = recorder.count();
        let sent = Instant::now();
        window.command("flash");
        let drawn = window.next("flashed")["drawn"]
            .as_f64()
            .map(instant_at_host_seconds)
            .expect("the window says when it drew");
        let arrival = recorder
            .wait_for(before, |a| {
                a.dirty.is_some() && changed_around(a, strip).is_some()
            })
            .expect("the strip's frame");
        let displayed = arrival
            .displayed
            .expect("ScreenCaptureKit says when the frame was displayed");
        drawing.push(drawn.saturating_duration_since(sent));
        to_display.push(displayed.saturating_duration_since(drawn));
        delivery.push(arrival.at.saturating_duration_since(displayed));
        total.push(arrival.at - sent);
    }
    report(format!(
        "command to drawn in the window (test overhead): {}",
        milliseconds(&mut drawing)
    ));
    report(format!(
        "drawn to on the display (refresh wait and compositing): {}",
        milliseconds(&mut to_display)
    ));
    report(format!(
        "on the display to our callback (ScreenCaptureKit and our queue): {}",
        milliseconds(&mut delivery)
    ));
    report(format!(
        "command to frame in total: {}",
        milliseconds(&mut total)
    ));
    drop(capture);
}

fn ms(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1000.0
}

#[test]
#[ignore = "needs a disposable Mac desktop; see the module documentation"]
fn excluded_windows_stay_out_of_the_capture() {
    require_disposable_mac();
    let display = main_display().expect("the main display");
    let mut window = TestWindow::open();
    let id = u32::try_from(window.ready["window"].as_u64().expect("a window number"))
        .expect("a CGWindowID");
    let recorder = Arc::new(Recorder::default());
    let strip = display
        .rect_to_px(window.frame("strip"))
        .expect("the strip is on the main display");
    recorder.set_probe(strip.x as u32 + 5, strip.y as u32 + 5);
    let _capture =
        MacCapture::start(&display, &[id], Arc::clone(&recorder) as _).expect("the capture starts");
    let first = recorder.wait_for(0, |_| true).expect("a first frame");
    for _ in 0..3 {
        let before = recorder.count();
        window.command("flash");
        window.next("flashed");
        thread::sleep(Duration::from_millis(400));
        let changed =
            recorder.wait_for(before, |a| a.probe.is_some_and(|p| Some(p) != first.probe));
        assert!(
            changed.is_none(),
            "the excluded window's strip showed up in the capture"
        );
    }
    report(format!(
        "window {id} left out of the capture: its strip never changed the captured pixels"
    ));
}

#[test]
#[ignore = "needs a disposable Mac desktop; see the module documentation"]
fn the_capture_ends_after_the_idle_time_following_a_call() {
    require_disposable_mac();
    let mut window = TestWindow::open();
    let platform: Arc<dyn Platform> =
        Arc::new(MacPlatform::new(Box::new(Vec::new), Box::new(Vec::new)));
    let feed = ScreenFeed::with(platform, Duration::from_secs(1), Arc::new(SystemClock));
    let interrupt = Interrupt::new(CancelToken::new());
    {
        let _call = feed.begin_call().expect("the capture starts");
        feed.current_frame(WAIT, &interrupt)
            .expect("a frame arrives");
    }
    thread::sleep(Duration::from_millis(1600));
    assert_nothing_runs_or_captures(&feed, &mut window, "after the idle time following a call");
    let after_idle = feed.current_frame(Duration::from_millis(700), &interrupt);
    assert!(
        matches!(after_idle, Err(DeviceError::NoPicture(_))),
        "the capture still ran after the idle time"
    );
    feed.start_viewer(FrameSink::from_fn(|_| {}))
        .expect("the capture starts");
    thread::sleep(Duration::from_secs(1));
    feed.stop_viewer();
    thread::sleep(Duration::from_millis(300));
    assert_nothing_runs_or_captures(&feed, &mut window, "after the last viewer left");
}

/// Over 3 s in which the screen changes: no frame arrives, no picture is taken, no background thread of this crate
/// runs.
fn assert_nothing_runs_or_captures(feed: &ScreenFeed, window: &mut TestWindow, when: &str) {
    let (frames, pictures) = (feed.frames_received(), pictures_taken());
    for _ in 0..3 {
        window.command("flash");
        window.next("flashed");
        thread::sleep(Duration::from_secs(1));
    }
    let [full, small, stalls] = pictures_taken();
    assert_eq!(
        (
            feed.frames_received() - frames,
            full - pictures[0],
            small - pictures[1],
            stalls - pictures[2]
        ),
        (0, 0, 0, 0),
        "{when}: frames, full and small pictures, and stalls reported in 3 s"
    );
    assert_eq!(
        crate::background::Running::count(),
        0,
        "{when}: background threads still running"
    );
}

/// After the display changes size, a viewer's input is refused until a picture of the new size is out, and then lands
/// in the new picture's pixels.
#[test]
#[ignore = "needs a disposable Mac desktop; see the module documentation"]
fn viewer_input_waits_for_the_picture_of_a_changed_display() {
    require_disposable_mac();
    let window = TestWindow::open();
    let platform: Arc<dyn Platform> =
        Arc::new(MacPlatform::new(Box::new(Vec::new), Box::new(Vec::new)));
    let feed = ScreenFeed::new(Arc::clone(&platform));
    let pictures = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&pictures);
    feed.start_viewer(FrameSink::from_fn(move |frame| {
        seen.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((Instant::now(), (frame.width, frame.height)));
    }))
    .expect("the capture starts");
    let before = main_display().expect("the main display").size;
    let switching = Instant::now();
    let Some(_other) = OtherMode::other_size() else {
        report(
            "no display mode of another size here: the display change could not be tested".into(),
        );
        feed.stop_viewer();
        return;
    };
    let after = main_display().expect("the main display").size;
    let new_size = (after.width, after.height);
    // Input is let through only after a picture of the new size reached the viewer; the feed may already have
    // followed the display on its own (a glance) while the switch settled.
    let mut answers = Vec::new();
    let deadline = Instant::now() + WAIT;
    let display = loop {
        let asked = Instant::now();
        match feed.display_for_input() {
            Ok(display) => break display,
            Err(refused) => answers.push(format!("{:.0} ms: {refused}", ms(asked - switching))),
        }
        assert!(
            Instant::now() < deadline,
            "input never let through: {answers:?}"
        );
        thread::sleep(Duration::from_millis(10));
    };
    let accepted = Instant::now();
    let first_new = pictures
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .find(|(_, size)| *size == new_size)
        .map(|(at, _)| *at);
    report(format!(
        "display changed from {before:?} to {after:?} pixels; input refused {} times ({answers:?}); first picture \
         of the new size {:?} ms and input let through {:.0} ms after the switch began",
        answers.len(),
        first_new.map(|at| ms(at - switching).round()),
        ms(accepted - switching)
    ));
    assert!(
        first_new.is_some_and(|at| at <= accepted),
        "input was let through before a picture of the new display reached the viewer"
    );
    assert_eq!(display.size, after);
    let pad_os = window.frame("pad");
    let pad = display
        .rect_to_px(pad_os)
        .expect("the pad is on the main display");
    let at = PxPoint {
        x: pad.x + pad.w as i32 / 2,
        y: pad.y + pad.h as i32 / 2,
    };
    platform
        .inject(&[OsInput::Button {
            at: display.to_os(at),
            button: MouseButton::Left,
            down: true,
            clicks: 1,
        }])
        .expect("the press is posted");
    platform
        .inject(&[OsInput::Button {
            at: display.to_os(at),
            button: MouseButton::Left,
            down: false,
            clicks: 1,
        }])
        .expect("the release is posted");
    let down = window.next("down");
    assert_near(&down["x"], pad_os.w / 2.0, "click x in the pad");
    assert_near(&down["y"], pad_os.h / 2.0, "click y in the pad");
    feed.stop_viewer();
}

// ---------------------------------------------------------------- input

fn click(injector: &mut Injector, at: OsPoint, button: MouseButton, clicks: u8) {
    for input in [
        OsInput::Move(at),
        OsInput::Button {
            at,
            button,
            down: true,
            clicks,
        },
        OsInput::Button {
            at,
            button,
            down: false,
            clicks,
        },
    ] {
        injector.inject(&input).expect("the click is posted");
    }
}

fn press(injector: &mut Injector, keys: &[KeyCode], key: KeyCode) {
    let downs = keys
        .iter()
        .map(|&k| (k, true))
        .chain([(key, true), (key, false)]);
    for (key, down) in downs.chain(keys.iter().rev().map(|&k| (k, false))) {
        injector
            .inject(&OsInput::Key { key, down })
            .expect("the key is posted");
    }
}

fn watch_person() -> (EventTapWatch, Arc<Mutex<Vec<PersonInput>>>) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&seen);
    let watch = EventTapWatch::start(Arc::new(move |input| {
        sink.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(input)
    }))
    .expect("the event tap starts (is Accessibility granted?)");
    (watch, seen)
}

#[test]
#[ignore = "needs a disposable Mac desktop; see the module documentation"]
fn injected_input_arrives_in_the_window_and_never_counts_as_the_persons() {
    require_disposable_mac();
    let mut window = TestWindow::open();
    let (watch, seen) = watch_person();
    let mut injector = Injector::default();
    let pad = window.frame("pad");
    let on_pad = |x: f64, y: f64| OsPoint {
        x: pad.x + x,
        y: pad.y + y,
    };

    click(&mut injector, on_pad(50.0, 40.0), MouseButton::Left, 1);
    let down = window.next("down");
    assert_eq!(down["clicks"], 1);
    assert_near(&down["x"], 50.0, "click x");
    assert_near(&down["y"], 40.0, "click y");
    window.next("up");

    thread::sleep(Duration::from_millis(600));
    click(&mut injector, on_pad(70.0, 70.0), MouseButton::Left, 1);
    click(&mut injector, on_pad(70.0, 70.0), MouseButton::Left, 2);
    window.next("down");
    assert_eq!(
        window.next("down")["clicks"],
        2,
        "the second press is a double click"
    );

    click(&mut injector, on_pad(80.0, 80.0), MouseButton::Right, 1);
    window.next("rightdown");

    let (from, to) = (on_pad(20.0, 20.0), on_pad(150.0, 100.0));
    injector.inject(&OsInput::Move(from)).unwrap();
    injector
        .inject(&OsInput::Button {
            at: from,
            button: MouseButton::Left,
            down: true,
            clicks: 1,
        })
        .unwrap();
    for step in 1..=10 {
        let along = f64::from(step) / 10.0;
        injector
            .inject(&OsInput::Move(OsPoint {
                x: from.x + (to.x - from.x) * along,
                y: from.y + (to.y - from.y) * along,
            }))
            .unwrap();
        thread::sleep(Duration::from_millis(10));
    }
    injector
        .inject(&OsInput::Button {
            at: to,
            button: MouseButton::Left,
            down: false,
            clicks: 1,
        })
        .unwrap();
    window.skip_pending();
    let up = window.next("up");
    assert_eq!(up["dragged"], true, "the window saw a drag");
    assert_near(&up["x"], 150.0, "drag end x");
    assert_near(&up["y"], 100.0, "drag end y");

    injector
        .inject(&OsInput::Wheel {
            at: on_pad(100.0, 100.0),
            dx: 0,
            dy: 40,
        })
        .unwrap();
    let scroll = window.next("scroll");
    report(format!("scrolling down by 40 pixels arrived as {scroll}"));
    assert!(
        scroll["dy"].as_f64().expect("dy") < 0.0,
        "a scroll down reaches AppKit with a negative deltaY"
    );

    press(
        &mut injector,
        &[KeyCode::MetaLeft, KeyCode::ShiftLeft],
        KeyCode::KeyK,
    );
    let shortcut = window.next("key");
    assert_eq!(
        (shortcut["cmd"].as_bool(), shortcut["shift"].as_bool()),
        (Some(true), Some(true)),
        "{shortcut}"
    );
    assert_eq!(
        shortcut["chars"].as_str().map(str::to_lowercase).as_deref(),
        Some("k"),
        "{shortcut}"
    );
    press(&mut injector, &[KeyCode::ControlLeft], KeyCode::KeyA);
    let control = window.next("key");
    assert_eq!(
        (control["ctrl"].as_bool(), control["cmd"].as_bool()),
        (Some(true), Some(false)),
        "{control}"
    );

    window.command("focus-field");
    thread::sleep(Duration::from_millis(200));
    injector.inject(&OsInput::Text(TYPED.into())).unwrap();
    thread::sleep(Duration::from_millis(300));
    window.skip_pending();
    window.command("field");
    assert_eq!(window.next("field")["value"], TYPED);

    press(&mut injector, &[], KeyCode::Enter);
    window.next("send");

    drop(watch);
    let seen = seen.lock().unwrap_or_else(PoisonError::into_inner).clone();
    assert!(
        seen.is_empty(),
        "injected input was reported as the person's: {seen:?}"
    );
}

// ---------------------------------------------------------------- changes on a still screen

/// How long a click's effect may take to reach the viewer before it counts as missed; the median is about 15 ms.
const CLICK_DEADLINE: Duration = Duration::from_millis(300);
/// How long a change without input may take: `ScreenFeed` takes a small picture at least every `glance::MAX_GAP`,
/// which makes the stream deliver what it missed.
const CHANGE_DEADLINE: Duration = Duration::from_millis(3500);
/// The pause after each change, in turn: quick changes, and ones after a still screen.
const TOGGLE_GAPS_MS: [u64; 8] = [16, 40, 120, 300, 600, 16, 900, 250];

/// Stillness after which `ScreenFeed` glances at the screen least often.
const LONG_STILLNESS: Duration = Duration::from_secs(12);
const LONG_STILL_CHANGES: usize = 4;

/// The pad state a BGRA pixel shows, by its strongest channel: 0 blue, 1 red, 2 green.
pub(super) fn pad_state_of(pixel: [u8; 4]) -> usize {
    let [blue, green, red, _] = pixel;
    if blue >= green && blue >= red {
        0
    } else if red >= green {
        1
    } else {
        2
    }
}

/// The pad state each frame showed, with when it arrived: from the stream itself or from `ScreenFeed`'s viewer.
pub(super) struct ViewerTrace {
    probe: (u32, u32),
    states: Mutex<Vec<(Instant, usize)>>,
    arrived: Condvar,
}

impl ViewerTrace {
    pub(super) fn new(probe: (u32, u32)) -> Arc<Self> {
        Arc::new(Self {
            probe,
            states: Mutex::default(),
            arrived: Condvar::new(),
        })
    }

    fn record(&self, frame: &Frame<'_>) {
        let at = self.probe.1 as usize * frame.stride + self.probe.0 as usize * 4;
        let pixel = [
            frame.bgra[at],
            frame.bgra[at + 1],
            frame.bgra[at + 2],
            frame.bgra[at + 3],
        ];
        let mut states = self.states.lock().unwrap_or_else(PoisonError::into_inner);
        states.push((Instant::now(), pad_state_of(pixel)));
        self.arrived.notify_all();
    }

    fn sink(self: &Arc<Self>) -> FrameSink {
        let trace = Arc::clone(self);
        FrameSink::from_fn(move |frame| trace.record(frame))
    }

    /// When a frame showing `state` arrived after `since`, waiting at most `deadline`.
    pub(super) fn wait_for(
        &self,
        since: Instant,
        state: usize,
        deadline: Duration,
    ) -> Option<Instant> {
        let mut states = self.states.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            if let Some(&(at, _)) = states.iter().find(|&&(at, s)| at >= since && s == state) {
                return Some(at);
            }
            let left = (since + deadline).saturating_duration_since(Instant::now());
            if left.is_zero() {
                return None;
            }
            states = self
                .arrived
                .wait_timeout(states, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    pub(super) fn wait_for_first(&self) {
        let states = self.states.lock().unwrap_or_else(PoisonError::into_inner);
        let (states, _) = self
            .arrived
            .wait_timeout_while(states, WAIT, |states| states.is_empty())
            .unwrap_or_else(PoisonError::into_inner);
        assert!(!states.is_empty(), "a first frame arrived");
    }

    fn newest(&self) -> usize {
        let states = self.states.lock().unwrap_or_else(PoisonError::into_inner);
        states.last().expect("a frame arrived").1
    }
}

impl FrameReceiver for ViewerTrace {
    fn receive(&self, frame: Arc<dyn CapturedFrame>) {
        self.record(&frame.frame());
    }
}

/// ScreenCaptureKit's stream alone, or the way that ships: `ScreenFeed` with its comparisons (after input, for an
/// agent's answer, and glances while a viewer watches).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Capturing {
    StreamOnly,
    Checked,
}

/// A running capture of either kind.
enum Running {
    Stream(MacCapture),
    Feed(Arc<ScreenFeed>),
}

impl Running {
    fn start(capturing: Capturing, display: &Display, trace: &Arc<ViewerTrace>) -> Self {
        let running = match capturing {
            Capturing::StreamOnly => Running::Stream(
                MacCapture::start(display, &[], Arc::clone(trace) as _)
                    .expect("the capture starts"),
            ),
            Capturing::Checked => {
                let platform: Arc<dyn Platform> =
                    Arc::new(MacPlatform::new(Box::new(Vec::new), Box::new(Vec::new)));
                let feed = ScreenFeed::new(platform);
                feed.start_viewer(trace.sink()).expect("the capture starts");
                Running::Feed(feed)
            }
        };
        trace.wait_for_first();
        running
    }

    fn input_injected(&self) {
        if let Running::Feed(feed) = self {
            feed.input_injected();
        }
    }

    /// The pad state an agent's answer would show now.
    fn answer(&self, trace: &ViewerTrace, interrupt: &Interrupt) -> usize {
        match self {
            Running::Stream(_) => trace.newest(),
            Running::Feed(feed) => {
                let frame = feed.current_frame(WAIT, interrupt).expect("a picture");
                pad_state_of(pixel(&*frame, trace.probe.0, trace.probe.1))
            }
        }
    }

    fn stop(self) {
        match self {
            Running::Stream(capture) => drop(capture),
            Running::Feed(feed) => feed.stop_viewer(),
        }
    }
}

/// What one way of capturing showed over the rounds.
#[derive(Default)]
struct CheckTally {
    click_latencies: Vec<Duration>,
    clicks: usize,
    /// Clicks whose effect never reached the viewer within [`CLICK_DEADLINE`].
    clicks_missed: usize,
    change_latencies: Vec<Duration>,
    changes: usize,
    /// Changes without input that never reached the viewer within [`CHANGE_DEADLINE`].
    changes_missed: usize,
    /// Changes without input that took longer than [`CLICK_DEADLINE`], by whether the colour was the one shown two
    /// changes earlier, and by the pause before the change was at least 300 ms.
    slow_by_kind: [[usize; 2]; 2],
    by_kind: [[usize; 2]; 2],
    /// Agent answers, after the screen settled, that showed the pad as it was before the change.
    stale_answers: usize,
    answers: usize,
    /// Pictures taken apart from the stream, full and small, and stalls the stream reported.
    pictures: [u32; 3],
    own: Duration,
    server: Duration,
    seconds: f64,
}

impl CheckTally {
    fn describe(&mut self, capturing: Capturing) -> String {
        let share = |time: Duration, seconds: f64| 100.0 * time.as_secs_f64() / seconds;
        let [[new_quick, new_paused], [back_quick, back_paused]] = self.slow_by_kind;
        let [
            [all_new_quick, all_new_paused],
            [all_back_quick, all_back_paused],
        ] = self.by_kind;
        format!(
            "{capturing:?}: viewer missed {} of {} clicks within {} ms (click to frame {}) and {} of {} changes \
             without input within {} ms (change to frame {}); changes slower than {} ms: to a new colour {new_quick} \
             of {all_new_quick} after a short pause and {new_paused} of {all_new_paused} after 300 ms or more, back \
             to the colour two changes earlier {back_quick} of {all_back_quick} and {back_paused} of \
             {all_back_paused}; {} of {} agent answers showed the pad before the change; this process {:.1} % of a \
             core, WindowServer {:.1} %; pictures taken apart from the stream: {} full, {} small; {} stalls reported",
            self.clicks_missed,
            self.clicks,
            CLICK_DEADLINE.as_millis(),
            milliseconds(&mut self.click_latencies),
            self.changes_missed,
            self.changes,
            CHANGE_DEADLINE.as_millis(),
            milliseconds(&mut self.change_latencies),
            CLICK_DEADLINE.as_millis(),
            self.stale_answers,
            self.answers,
            share(self.own, self.seconds),
            share(self.server, self.seconds),
            self.pictures[0],
            self.pictures[1],
            self.pictures[2],
        )
    }
}

/// The test window's pad and the state of the rounds.
struct PadRounds {
    window: TestWindow,
    injector: Injector,
    interrupt: Interrupt,
    pad: OsRect,
    /// The pad's state now and after the two changes before.
    states: [usize; 3],
}

impl PadRounds {
    fn changed_to(&mut self, state: usize) {
        self.states = [state, self.states[0], self.states[1]];
    }

    /// `count` injected clicks on the pad; every fifth also as an agent's answer.
    fn clicks(
        &mut self,
        running: &Running,
        trace: &ViewerTrace,
        count: usize,
        tally: &mut CheckTally,
    ) {
        for index in 0..count {
            let sent = Instant::now();
            running.input_injected();
            click(&mut self.injector, centre(self.pad), MouseButton::Left, 1);
            let state = self.window.next("down")["state"]
                .as_u64()
                .expect("the pad's state") as usize;
            self.changed_to(state);
            tally.clicks += 1;
            match trace.wait_for(sent, state, CLICK_DEADLINE) {
                Some(at) => tally.click_latencies.push(at - sent),
                None => tally.clicks_missed += 1,
            }
            if index % 5 == 4 {
                self.answer(running, trace, tally);
            }
            pause(index);
        }
    }

    /// Changes the window makes by itself after [`LONG_STILLNESS`], when `ScreenFeed` glances only every few seconds:
    /// how long each took to reach the viewer, `None` for longer than [`WAIT`].
    fn changes_after_long_stillness(&mut self, trace: &ViewerTrace) -> Vec<Option<Duration>> {
        (0..LONG_STILL_CHANGES)
            .map(|_| {
                thread::sleep(LONG_STILLNESS);
                let state = (self.states[0] + 1) % 3;
                let sent = Instant::now();
                self.window.command(&format!("pad {state}"));
                self.window.next("painted");
                self.changed_to(state);
                trace.wait_for(sent, state, WAIT).map(|at| at - sent)
            })
            .collect()
    }

    /// `count` changes the window makes by itself, through all three colours, each also as an agent's answer.
    fn changes(
        &mut self,
        running: &Running,
        trace: &ViewerTrace,
        count: usize,
        tally: &mut CheckTally,
    ) {
        for index in 0..count {
            // Steps of +1, +1, +2, +2, …: both new colours and returns to the colour two changes earlier.
            let state = (self.states[0] + 1 + index / 2 % 2) % 3;
            let back = usize::from(state == self.states[1]);
            let paused = usize::from(
                TOGGLE_GAPS_MS[(index + TOGGLE_GAPS_MS.len() - 1) % TOGGLE_GAPS_MS.len()] >= 300,
            );
            let sent = Instant::now();
            self.window.command(&format!("pad {state}"));
            self.window.next("painted");
            self.changed_to(state);
            tally.changes += 1;
            tally.by_kind[back][paused] += 1;
            match trace.wait_for(sent, state, CHANGE_DEADLINE) {
                Some(at) => {
                    tally.change_latencies.push(at - sent);
                    if at - sent > CLICK_DEADLINE {
                        tally.slow_by_kind[back][paused] += 1;
                    }
                }
                None => {
                    tally.changes_missed += 1;
                    tally.slow_by_kind[back][paused] += 1;
                }
            }
            self.answer(running, trace, tally);
            pause(index);
        }
    }

    /// An agent's answer after the screen settled.
    fn answer(&self, running: &Running, trace: &ViewerTrace, tally: &mut CheckTally) {
        thread::sleep(SettleRule::STANDARD.quiet);
        tally.answers += 1;
        tally.stale_answers +=
            usize::from(running.answer(trace, &self.interrupt) != self.states[0]);
    }
}

fn pause(index: usize) {
    thread::sleep(Duration::from_millis(
        TOGGLE_GAPS_MS[index % TOGGLE_GAPS_MS.len()],
    ));
}

/// The largest difference of any channel between two pictures of the same size.
fn largest_difference(a: &Frame<'_>, b: &Frame<'_>) -> u8 {
    let row_bytes = a.width as usize * 4;
    a.bgra
        .chunks(a.stride)
        .zip(b.bgra.chunks(b.stride))
        .take(a.height as usize)
        .flat_map(|(row_a, row_b)| row_a[..row_bytes].iter().zip(&row_b[..row_bytes]))
        .map(|(x, y)| x.abs_diff(*y))
        .max()
        .unwrap_or(0)
}

/// A picture taken apart from the stream differs from the stream's frame of a still screen only by rounding, which
/// `changed_tiles` ignores; two small pictures of it are the same.
#[test]
#[ignore = "needs a disposable Mac desktop; see the module documentation"]
fn separate_pictures_of_a_still_screen_match_the_stream() {
    require_disposable_mac();
    let display = main_display().expect("the main display");
    let _window = TestWindow::open();
    let (capture, recorder) = start_capture(&display);
    thread::sleep(Duration::from_millis(500));
    let taking = Instant::now();
    let picture = capture
        .picture_now()
        .expect("SCScreenshotManager answers")
        .expect("macOS 14 or newer");
    let took = taking.elapsed();
    let small = || {
        let taking = Instant::now();
        let small = capture
            .small_picture()
            .expect("SCScreenshotManager answers")
            .expect("macOS 14 or newer");
        (small, taking.elapsed())
    };
    let ((first, small_took), (second, _)) = (small(), small());
    let newest = recorder.newest();
    let changed = changed_tiles(&newest.frame(), &picture.frame());
    report(format!(
        "separate picture of a still screen: {} ms, {}x{}; largest channel difference from the stream's frame {}, \
         tiles counted as changed {:?}; small picture {}x{} in {} ms, largest difference between two {}",
        ms(took),
        picture.frame().width,
        picture.frame().height,
        largest_difference(&newest.frame(), &picture.frame()),
        changed,
        first.frame().width,
        first.frame().height,
        ms(small_took),
        largest_difference(&first.frame(), &second.frame())
    ));
    assert!(
        changed.is_empty(),
        "the separate picture matches the stream's frame"
    );
    assert!(
        changed_tiles(&first.frame(), &second.frame()).is_empty(),
        "two small pictures of a still screen match"
    );
}

/// The pictures taken apart from the stream so far, full and small, and the stalls reported.
pub(super) fn pictures_taken() -> [u32; 3] {
    [
        &PICTURES_TAKEN.full,
        &PICTURES_TAKEN.small,
        &PICTURES_TAKEN.stalls,
    ]
    .map(|n| n.load(Ordering::Relaxed))
}

/// Pictures taken apart from the stream since `before`, per second over `seconds`.
fn pictures_per_second(before: [u32; 3], seconds: f64) -> String {
    let [full, small, stalls] = pictures_taken();
    let rate = |now: u32, then: u32| f64::from(now - then) / seconds;
    format!(
        "per second: {:.2} full pictures, {:.2} small ones, {:.2} stalls reported",
        rate(full, before[0]),
        rate(small, before[1]),
        rate(stalls, before[2])
    )
}

/// The processor time of this process and of WindowServer, as shares of one core, and the pictures taken, over
/// `seconds` of a still screen.
fn still_screen_cost(seconds: u64) -> String {
    let (own, server, pictures) = (
        own_processor_time(),
        processor_time_of("WindowServer"),
        pictures_taken(),
    );
    thread::sleep(Duration::from_secs(seconds));
    let share = |time: Duration| 100.0 * time.as_secs_f64() / seconds as f64;
    format!(
        "this process {:.2} % of a core, WindowServer {:.2} %; {}",
        share(own_processor_time() - own),
        share(processor_time_of("WindowServer") - server),
        pictures_per_second(pictures, seconds as f64)
    )
}

/// The way that ships against ScreenCaptureKit's stream alone, in alternating rounds of clicks on the pad and of
/// changes the window makes by itself: how often and how late the viewer and an agent's answer saw a change, and
/// the processor time of this process and WindowServer, while changing and on a still screen. The way that ships
/// must show every change to both.
#[test]
#[ignore = "needs a disposable Mac desktop; see the module documentation"]
fn every_change_reaches_the_viewer_and_the_agent() {
    const ROUNDS: usize = 4;
    const PER_ROUND: usize = 25;
    const STILL_SECONDS: u64 = 20;
    require_disposable_mac();
    let display = main_display().expect("the main display");
    let window = TestWindow::open();
    let pad = window.frame("pad");
    let pad_px = display
        .rect_to_px(pad)
        .expect("the pad is on the main display");
    let probe = (pad_px.x as u32 + 10, pad_px.y as u32 + 10);
    let mut rounds = PadRounds {
        window,
        injector: Injector::default(),
        interrupt: Interrupt::new(CancelToken::new()),
        pad,
        states: [0; 3],
    };
    rounds
        .injector
        .inject(&OsInput::Move(centre(pad)))
        .expect("the pointer moves");
    thread::sleep(Duration::from_millis(300));
    let mut tallies = [
        (Capturing::StreamOnly, CheckTally::default()),
        (Capturing::Checked, CheckTally::default()),
    ];
    let mut still = Vec::new();
    let mut long_still = Vec::new();
    for round in 0..ROUNDS {
        for (capturing, tally) in &mut tallies {
            let trace = ViewerTrace::new(probe);
            let running = Running::start(*capturing, &display, &trace);
            let (own, server, started, pictures) = (
                own_processor_time(),
                processor_time_of("WindowServer"),
                Instant::now(),
                pictures_taken(),
            );
            rounds.clicks(&running, &trace, PER_ROUND, tally);
            rounds.changes(&running, &trace, PER_ROUND, tally);
            for (sum, (now, then)) in tally
                .pictures
                .iter_mut()
                .zip(pictures_taken().into_iter().zip(pictures))
            {
                *sum += now - then;
            }
            tally.own += own_processor_time() - own;
            tally.server += processor_time_of("WindowServer") - server;
            tally.seconds += started.elapsed().as_secs_f64();
            if round == 0 {
                // The first half includes the small pictures' ramp to their slowest pace; the second is the steady
                // state.
                let first = still_screen_cost(STILL_SECONDS / 2);
                let steady = still_screen_cost(STILL_SECONDS / 2);
                still.push((
                    *capturing,
                    format!("seconds 0-10: {first}; seconds 10-20: {steady}"),
                ));
                if *capturing == Capturing::Checked {
                    long_still.extend(rounds.changes_after_long_stillness(&trace));
                }
            }
            running.stop();
        }
    }
    for (capturing, cost) in still {
        report(format!(
            "{capturing:?}, still screen with a viewer for {STILL_SECONDS} s: {cost}"
        ));
    }
    for (capturing, tally) in &mut tallies {
        report(tally.describe(*capturing));
    }
    report(format!(
        "Checked, changes without input after {} s of stillness: change to frame {long_still:?}",
        LONG_STILLNESS.as_secs()
    ));
    let checked = &tallies[1].1;
    assert_eq!(
        (
            checked.clicks_missed,
            checked.changes_missed,
            checked.stale_answers
        ),
        (0, 0, 0),
        "with ScreenFeed's comparisons, every change reaches the viewer and every answer"
    );
}

#[test]
#[ignore = "needs a disposable Mac desktop; see the module documentation"]
fn a_panel_can_have_the_keyboard_while_another_app_is_in_front() {
    require_disposable_mac();
    let mut window = TestWindow::open();
    let window_pid = i32::try_from(window.child.id()).expect("a process id");
    let finder = Command::new("osascript")
        .args(["-e", "tell application \"Finder\" to activate"])
        .status();
    assert!(
        finder.is_ok_and(|status| status.success()),
        "Finder comes to the front"
    );
    thread::sleep(Duration::from_secs(1));
    window.command("panel");
    let panel = window.next("panel");
    // Asked through the window list rather than NSWorkspace: a test process runs no main run loop, so NSWorkspace
    // would keep this answer for every later test.
    let frontmost = frontmost_window_owner();
    report(format!(
        "non-activating panel: {panel}; frontmost app's process {frontmost:?}, the panel's {window_pid}"
    ));
    assert_ne!(
        frontmost,
        Some(window_pid),
        "the panel's app is not the frontmost one"
    );
    assert_eq!(panel["panelKey"], true, "the panel has the keyboard");
    assert_eq!(
        panel["hasKeyWindow"], true,
        "inside its app, NSApp.keyWindow shows it"
    );
    Injector::default()
        .inject(&OsInput::Text("hi".into()))
        .expect("the text is posted");
    let typed = window.next("paneltext");
    report(format!(
        "text injected while another app was frontmost reached the panel: {typed}"
    ));
    assert_eq!(typed["value"], "hi");
}

/// The owner of the frontmost ordinary window (layer 0).
fn frontmost_window_owner() -> Option<i32> {
    use objc2_core_graphics::{
        CGWindowListCopyWindowInfo, CGWindowListOption, kCGWindowLayer, kCGWindowOwnerPID,
    };
    let option =
        CGWindowListOption::OptionOnScreenOnly | CGWindowListOption::ExcludeDesktopElements;
    let windows = CGWindowListCopyWindowInfo(option, 0)?;
    (0..windows.count()).find_map(|i| {
        // SAFETY: the window list holds one CFDictionary per window, keyed by CFStrings.
        unsafe {
            let window = windows
                .value_at_index(i)
                .cast::<objc2_core_foundation::CFDictionary>()
                .as_ref()?;
            let number = |key: &objc2_core_foundation::CFString| {
                window
                    .value((key as *const objc2_core_foundation::CFString).cast())
                    .cast::<objc2_core_foundation::CFNumber>()
                    .as_ref()?
                    .as_i64()
            };
            (number(kCGWindowLayer)? == 0)
                .then(|| number(kCGWindowOwnerPID).map(|pid| pid as i32))
                .flatten()
        }
    })
}

// ---------------------------------------------------------------- watching the person

#[test]
#[ignore = "needs a disposable Mac desktop; see the module documentation"]
fn the_event_tap_hears_unmarked_mouse_and_keys() {
    require_disposable_mac();
    let granted = permissions::current();
    let listen = CGPreflightListenEventAccess();
    report(format!(
        "permissions: Accessibility {}, Screen Recording {}, Input Monitoring {listen}",
        granted.control, granted.screen_capture
    ));
    let window = TestWindow::open();
    let (watch, seen) = watch_person();
    // Events from a source without our mark stand in for the person's mouse and keyboard.
    let source = CGEventSource::new(CGEventSourceStateID::Private).expect("an event source");
    let at = centre(window.frame("pad"));
    let mouse = CGEvent::new_mouse_event(
        Some(&source),
        CGEventType::MouseMoved,
        objc2_core_foundation::CGPoint { x: at.x, y: at.y },
        CGMouseButton::Left,
    )
    .expect("a mouse event");
    CGEvent::post(CGEventTapLocation::HIDEventTap, Some(&mouse));
    for down in [true, false] {
        let key =
            CGEvent::new_keyboard_event(Some(&source), ESCAPE_KEY, down).expect("a key event");
        assert_eq!(
            CGEvent::integer_value_field(Some(&key), CGEventField::EventSourceUserData),
            0
        );
        CGEvent::post(CGEventTapLocation::HIDEventTap, Some(&key));
    }
    thread::sleep(Duration::from_millis(700));
    drop(watch);
    let seen = seen.lock().unwrap_or_else(PoisonError::into_inner).clone();
    report(format!("the listen-only tap heard {seen:?}"));
    assert!(
        seen.contains(&PersonInput::MouseMoved),
        "the tap hears the mouse"
    );
    assert!(
        seen.contains(&PersonInput::KeyDown(KeyKind::Escape)),
        "the tap heard no key with Accessibility {} and Input Monitoring {listen}: watching keys needs Input Monitoring",
        granted.control
    );
}

// ---------------------------------------------------------------- elements

#[test]
#[ignore = "needs a disposable Mac desktop; see the module documentation"]
fn elements_include_the_fields_without_the_password_and_the_default_button() {
    require_disposable_mac();
    let display = main_display().expect("the main display");
    let window = TestWindow::open();
    // A click makes the window's app the active one even when macOS declined its own activation.
    click(
        &mut Injector::default(),
        centre(window.frame("pad")),
        MouseButton::Left,
        1,
    );
    window.next("down");
    report(format!(
        "system-wide AXFocusedApplication: {:?} (Err: the AXError code)",
        system_wide_focus()
    ));
    let found = foreground(&display, crate::elements::MAX_ELEMENTS).expect("the elements are read");
    report(format!(
        "foreground app {:?}, window {:?}, {} elements",
        found.app,
        found.title,
        found.elements.len()
    ));
    let with_role = |role: Role| {
        found
            .elements
            .iter()
            .find(|e| e.role == role)
            .unwrap_or_else(|| panic!("a {role:?} in {:?}", found.elements))
    };
    let field = with_role(Role::TextField);
    assert_eq!(field.label, "Name");
    let password = with_role(Role::PasswordField);
    assert_eq!(
        password.value, None,
        "the password field's value is not read"
    );
    let send = found
        .elements
        .iter()
        .find(|e| e.role == Role::Button && e.label == "Send")
        .expect("the Send button");
    // AppKit's view frame includes the bezel's margin, so the Accessibility frame lies inside it.
    let view = window.frame("send");
    let inside = send.frame.x >= view.x - 1.0
        && send.frame.y >= view.y - 1.0
        && send.frame.x + send.frame.w <= view.x + view.w + 1.0
        && send.frame.y + send.frame.h <= view.y + view.h + 1.0;
    assert!(inside, "{:?} outside {view:?}", send.frame);
    assert!(
        !format!("{found:?}").contains("hunter2"),
        "the password appears nowhere"
    );

    let focused = focus().expect("the focus is read");
    report(format!("focus: {focused:?}"));
    assert_eq!(focused.executable.as_deref(), Some(WINDOW_NAME));
    assert_eq!(focused.default_button.as_deref(), Some("Send"));

    let under =
        element_at(centre(window.frame("send"))).expect("the element under the point is read");
    report(format!("element at the Send button's centre: {under:?}"));
    let under = under.expect("an element under the Send button");
    assert_eq!((under.role, under.label.as_str()), (Role::Button, "Send"));
    let pad = element_at(centre(window.frame("pad"))).expect("the element under the point is read");
    assert!(
        pad.as_ref().is_none_or(|e| !e.role.is_pressable()),
        "the pad is no button: {pad:?}"
    );
}
