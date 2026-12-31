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
use agenthub_core::screen::{DEFAULT_QUALITY, Rect, ScreenEncoder};
use objc2_core_foundation::{CFBoolean, CFDictionary};
use objc2_core_graphics::{
    CGBeginDisplayConfiguration, CGCompleteDisplayConfiguration, CGConfigureDisplayWithDisplayMode,
    CGConfigureOption, CGDisplayConfigRef, CGDisplayCopyAllDisplayModes, CGDisplayCopyDisplayMode,
    CGDisplayMode, CGError, CGEvent, CGEventField, CGEventSource, CGEventSourceStateID,
    CGEventTapLocation, CGEventType, CGMainDisplayID, CGMouseButton, CGPreflightListenEventAccess,
    CGRestorePermanentDisplayConfiguration, kCGDisplayShowDuplicateLowResolutionModes,
};
use serde_json::Value;

use super::capture::{FrameCounts, MacCapture, StreamSettings};
use super::display::main_display;
use super::elements::{element_at, focus, foreground, system_wide_focus};
use super::input::Injector;
use super::permissions;
use super::watch::EventTapWatch;
use super::{MacPlatform, instant_at_host_seconds};
use crate::clock::SystemClock;
use crate::elements::Role;
use crate::error::DeviceError;
use crate::feed::{ScreenFeed, SettleRule};
use crate::geometry::{Display, OsPoint, OsRect, PxRect};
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
        "median {:.1} ms, max {:.1} ms over {}",
        ms(durations[durations.len() / 2]),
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

struct TestWindow {
    child: Child,
    stdin: ChildStdin,
    events: Receiver<Value>,
    ready: Value,
}

impl TestWindow {
    fn open() -> Self {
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

    fn command(&mut self, command: &str) {
        writeln!(self.stdin, "{command}").expect("the test window reads commands");
    }

    /// The next report of kind `ev`; earlier reports of other kinds are skipped.
    fn next(&self, ev: &str) -> Value {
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

    fn frame(&self, name: &str) -> OsRect {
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

/// The probe pixel and the changed rectangles of one arrival.
type ProbeTrace = (Option<[u8; 4]>, Option<Vec<Rect>>);

/// What the recorder keeps of ScreenCaptureKit's buffers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Holding {
    /// The newest frame, as the product's `ScreenFeed` does.
    #[default]
    Newest,
    /// Nothing: every buffer goes back to ScreenCaptureKit as soon as its probe pixel was read.
    Nothing,
}

#[derive(Default)]
struct Recorder {
    arrivals: Mutex<Vec<Arrival>>,
    arrived: Condvar,
    holding: Holding,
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
        if self.holding == Holding::Newest {
            *self.newest.lock().unwrap_or_else(PoisonError::into_inner) = Some(Arc::clone(&frame));
        }
        self.arrivals
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(arrival);
        self.arrived.notify_all();
    }
}

/// The BGRA pixel at (x, y).
fn pixel(frame: &dyn CapturedFrame, x: u32, y: u32) -> [u8; 4] {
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
    fn holding(holding: Holding) -> Self {
        Self {
            holding,
            ..Self::default()
        }
    }

    fn count(&self) -> usize {
        self.arrivals
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }

    /// The first frame after the first `skip` ones that `matches`.
    fn wait_for(&self, skip: usize, matches: impl Fn(&Arrival) -> bool) -> Option<Arrival> {
        self.wait_for_within(skip, WAIT, matches)
    }

    /// As [`Recorder::wait_for`], waiting at most `within`.
    fn wait_for_within(
        &self,
        skip: usize,
        within: Duration,
        matches: impl Fn(&Arrival) -> bool,
    ) -> Option<Arrival> {
        let deadline = Instant::now() + within;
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

    fn probes_since(&self, skip: usize) -> Vec<ProbeTrace> {
        let arrivals = self.arrivals.lock().unwrap_or_else(PoisonError::into_inner);
        arrivals
            .iter()
            .skip(skip)
            .map(|a| (a.probe, a.dirty.clone()))
            .collect()
    }

    fn last_probe(&self) -> Option<[u8; 4]> {
        self.arrivals
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .last()?
            .probe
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
    let Some(_scaled) = DoubleScale::switch() else {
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
        let settings = StreamSettings {
            frame_limit: limit,
            ..StreamSettings::STANDARD
        };
        let capture = MacCapture::start_with(&display, &[], Arc::clone(&recorder) as _, settings)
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

/// The main display in a mode with two pixels per point, for this process only; macOS restores the mode when the
/// process ends, and dropping this restores it at once.
struct DoubleScale;

impl DoubleScale {
    fn switch() -> Option<Self> {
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
                (CGDisplayMode::pixel_width(Some(mode)) == 2 * CGDisplayMode::width(Some(mode)))
                    .then_some(mode)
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

impl Drop for DoubleScale {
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
        feed.latest_frame(WAIT, &interrupt)
            .expect("a frame arrives");
    }
    thread::sleep(Duration::from_millis(1600));
    window.command("flash");
    window.next("flashed");
    let after_idle = feed.latest_frame(Duration::from_millis(700), &interrupt);
    assert!(
        matches!(after_idle, Err(DeviceError::NoPicture(_))),
        "the capture still ran after the idle time"
    );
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

#[test]
#[ignore = "needs a disposable Mac desktop; see the module documentation"]
fn time_from_injected_click_to_changed_frame() {
    require_disposable_mac();
    let display = main_display().expect("the main display");
    let window = TestWindow::open();
    let (capture, recorder) = start_capture(&display);
    let pad = window.frame("pad");
    let pad_px = display
        .rect_to_px(pad)
        .expect("the pad is on the main display");
    // A pixel of the pad away from the pointer, which the click turns from blue to red or back.
    recorder.set_probe(pad_px.x as u32 + 10, pad_px.y as u32 + 10);
    let mut injector = Injector::default();
    injector
        .inject(&OsInput::Move(centre(pad)))
        .expect("the pointer moves");
    thread::sleep(Duration::from_millis(300));
    let (mut latencies, mut misses) = (Vec::new(), Vec::new());
    for round in 0..ROUNDS {
        thread::sleep(Duration::from_millis(600));
        let colour = recorder
            .last_probe()
            .expect("a frame with the probe arrived");
        let before = recorder.count();
        let clicked_at = Instant::now();
        click(&mut injector, centre(pad), MouseButton::Left, 1);
        let down = window.next("down");
        match recorder.wait_for(before, |a| a.probe.is_some_and(|p| p != colour)) {
            Some(arrival) => latencies.push(arrival.at - clicked_at),
            None => misses.push(format!(
                "round {round}: the window reported {down} but no frame changed the pad's colour {colour:?}; frames since \
                 the click: {:?}; macOS's own screenshot of that pixel (BGR): {:?}",
                recorder.probes_since(before),
                screenshot_pixel(pad.x + 10.0, pad.y + 10.0)
            )),
        }
    }
    report(format!(
        "injected click to captured frame showing its effect: {}; ScreenCaptureKit: {}",
        milliseconds(&mut latencies),
        describe_counts(capture.counts())
    ));
    assert!(misses.is_empty(), "{misses:#?}");
}

// ---------------------------------------------------------------- changes back to an earlier picture

/// How long a change's frame may take before it counts as missed; the median is about 15 ms.
const MISS_AFTER: Duration = Duration::from_millis(300);
/// The pause after each change's frame arrived, in turn: quick changes, and ones after a still screen.
const TOGGLE_GAPS_MS: [u64; 8] = [16, 40, 120, 300, 600, 16, 900, 250];
const TOGGLES_PER_WAY: usize = 50;

/// How the test changes the pad's colour.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ToggleWay {
    /// Injected clicks on the pad, blue and red in turn.
    Click,
    /// Commands to the window, blue and red in turn, with the pointer resting on the pad.
    CommandUnderPointer,
    /// Commands to the window through blue, red and green, the pointer away from the window.
    ThreeColours,
    /// Commands to the window, blue and red in turn, while a second window changes with every refresh.
    WhileAnotherWindowAnimates,
}

impl ToggleWay {
    const ALL: [ToggleWay; 4] = [
        ToggleWay::Click,
        ToggleWay::CommandUnderPointer,
        ToggleWay::ThreeColours,
        ToggleWay::WhileAnotherWindowAnimates,
    ];

    /// The pad state the `index`th change of this way goes to from `state`.
    fn next_state(self, state: usize, index: usize) -> usize {
        match self {
            // As the window's own click handling: red after anything but red.
            ToggleWay::Click
            | ToggleWay::CommandUnderPointer
            | ToggleWay::WhileAnotherWindowAnimates => usize::from(state != 1),
            // Steps of +1, +1, +2, +2, …: both cycles and returns to the colour two changes earlier.
            ToggleWay::ThreeColours => (state + 1 + index / 2 % 2) % 3,
        }
    }
}

/// The pad state a BGRA pixel shows, by its strongest channel: 0 blue, 1 red, 2 green.
fn pad_state_of(pixel: [u8; 4]) -> usize {
    let [blue, green, red, _] = pixel;
    if blue >= green && blue >= red {
        0
    } else if red >= green {
        1
    } else {
        2
    }
}

fn statuses(counts: &FrameCounts) -> [u32; 6] {
    counts
        .by_status
        .each_ref()
        .map(|n| n.load(Ordering::Relaxed))
}

/// Complete and idle sample buffers since `before`.
fn statuses_since(counts: &FrameCounts, before: [u32; 6]) -> String {
    let now = statuses(counts);
    format!(
        "{} complete, {} idle",
        now[0] - before[0],
        now[1] - before[1]
    )
}

/// One way's outcome.
#[derive(Default)]
struct Tally {
    latencies: Vec<Duration>,
    misses: Vec<String>,
}

/// Where the pad is and what the test knows about the capture, for the toggle loop.
struct PadProbe<'a> {
    capture: &'a MacCapture,
    recorder: &'a Recorder,
    probe: (u32, u32),
}

impl PadProbe<'_> {
    /// Waits for the frame that shows `state`; when none comes in time, finds out what happened.
    fn check(
        &self,
        state: usize,
        sent: Instant,
        before: usize,
        counts: [u32; 6],
        tally: &mut Tally,
    ) {
        let shows = |a: &Arrival| a.probe.map(pad_state_of) == Some(state);
        if let Some(arrival) = self.recorder.wait_for_within(before, MISS_AFTER, shows) {
            tally.latencies.push(arrival.at - sent);
            return;
        }
        let in_time = statuses_since(self.capture.counts(), counts);
        let late = self
            .recorder
            .wait_for_within(before, Duration::from_secs(1), shows)
            .map(|a| a.at - sent);
        let mut found = format!(
            "pad state {state}: no frame within {} ms ({in_time}); late: {late:?}",
            MISS_AFTER.as_millis()
        );
        if late.is_none() {
            found += &self.recover(state);
        }
        tally.misses.push(found);
    }

    /// What a separate screenshot shows, whether it brought the frame along, and whether `refresh` does.
    fn recover(&self, state: usize) -> String {
        let shows = |a: &Arrival| a.probe.map(pad_state_of) == Some(state);
        let (x, y) = self.probe;
        let before = self.recorder.count();
        let shooting = Instant::now();
        let screenshot = self
            .capture
            .picture_now()
            .map(|picture| picture.map(|frame| pad_state_of(pixel(&*frame, x, y))));
        let took = shooting.elapsed();
        let after_screenshot = self
            .recorder
            .wait_for_within(before, Duration::from_millis(200), shows)
            .is_some();
        let before = self.recorder.count();
        let counts = statuses(self.capture.counts());
        let refreshing = Instant::now();
        let refreshed = self.capture.refresh();
        let after_refresh = self
            .recorder
            .wait_for_within(before, Duration::from_millis(500), shows)
            .map(|a| a.at - refreshing);
        format!(
            "; screenshot shows state {screenshot:?} after {took:?}, the frame came with it: {after_screenshot}; \
             refresh {refreshed:?}, then {} and the frame after {after_refresh:?}; frames since the refresh: {:?}",
            statuses_since(self.capture.counts(), counts),
            self.recorder
                .probes_since(before)
                .iter()
                .map(|(probe, _)| probe.map(pad_state_of))
                .collect::<Vec<_>>()
        )
    }
}

/// Changes the pad's colour [`TOGGLES_PER_WAY`] times in each [`ToggleWay`], quickly and after pauses, and asserts
/// that every change reached a frame within [`MISS_AFTER`].
fn count_missed_changes(variant: &str, settings: StreamSettings, holding: Holding) {
    require_disposable_mac();
    let display = main_display().expect("the main display");
    let mut window = TestWindow::open();
    let recorder = Arc::new(Recorder::holding(holding));
    let pad = window.frame("pad");
    let pad_px = display
        .rect_to_px(pad)
        .expect("the pad is on the main display");
    let probe = (pad_px.x as u32 + 10, pad_px.y as u32 + 10);
    recorder.set_probe(probe.0, probe.1);
    let capture = MacCapture::start_with(&display, &[], Arc::clone(&recorder) as _, settings)
        .expect("the capture starts");
    recorder.wait_for(0, |_| true).expect("a first frame");
    let checker = PadProbe {
        capture: &capture,
        recorder: &recorder,
        probe,
    };
    let away = OsPoint {
        x: display.origin.x + 5.0,
        y: display.origin.y + f64::from(display.size.height) / display.scale - 5.0,
    };
    let mut injector = Injector::default();
    let mut state = 0;
    let mut all_misses = Vec::new();
    for way in ToggleWay::ALL {
        let resting = match way {
            ToggleWay::Click | ToggleWay::CommandUnderPointer => centre(pad),
            ToggleWay::ThreeColours | ToggleWay::WhileAnotherWindowAnimates => away,
        };
        injector
            .inject(&OsInput::Move(resting))
            .expect("the pointer moves");
        if way == ToggleWay::WhileAnotherWindowAnimates {
            window.command("animate-other");
            window.next("animating");
        }
        thread::sleep(Duration::from_millis(300));
        let (own, server, started) = (
            own_processor_time(),
            processor_time_of("WindowServer"),
            Instant::now(),
        );
        let mut tally = Tally::default();
        for index in 0..TOGGLES_PER_WAY {
            let next = way.next_state(state, index);
            let (before, counts) = (recorder.count(), statuses(capture.counts()));
            let sent = Instant::now();
            if way == ToggleWay::Click {
                click(&mut injector, resting, MouseButton::Left, 1);
                assert_eq!(
                    window.next("down")["state"],
                    next,
                    "the click toggled the pad"
                );
            } else {
                window.command(&format!("pad {next}"));
                window.next("painted");
            }
            state = next;
            checker.check(state, sent, before, counts, &mut tally);
            thread::sleep(Duration::from_millis(
                TOGGLE_GAPS_MS[index % TOGGLE_GAPS_MS.len()],
            ));
        }
        let seconds = started.elapsed().as_secs_f64();
        let share = |time: Duration| 100.0 * time.as_secs_f64() / seconds;
        let (own, server) = (
            own_processor_time() - own,
            processor_time_of("WindowServer") - server,
        );
        if way == ToggleWay::WhileAnotherWindowAnimates {
            window.command("still");
            window.next("still");
        }
        report(format!(
            "{variant}, {way:?}: {} of {TOGGLES_PER_WAY} changes missed; change to frame {}; this process {:.1} % of a \
             core, WindowServer {:.1} %",
            tally.misses.len(),
            if tally.latencies.is_empty() {
                "never".to_owned()
            } else {
                milliseconds(&mut tally.latencies)
            },
            share(own),
            share(server)
        ));
        for miss in &tally.misses {
            report(format!("{variant}, {way:?}: {miss}"));
        }
        all_misses.extend(tally.misses);
    }
    report(format!(
        "{variant}: ScreenCaptureKit {}",
        describe_counts(capture.counts())
    ));
    assert!(all_misses.is_empty(), "{variant}: {all_misses:#?}");
}

#[test]
#[ignore = "needs a disposable Mac desktop; see the module documentation"]
fn changes_back_to_an_earlier_colour_reach_a_frame() {
    count_missed_changes("standard stream", StreamSettings::STANDARD, Holding::Newest);
}

#[test]
#[ignore = "needs a disposable Mac desktop; see the module documentation"]
fn changes_back_to_an_earlier_colour_reach_a_frame_with_buffers_released_at_once() {
    count_missed_changes(
        "buffers released at once",
        StreamSettings::STANDARD,
        Holding::Nothing,
    );
}

#[test]
#[ignore = "needs a disposable Mac desktop; see the module documentation"]
fn changes_back_to_an_earlier_colour_reach_a_frame_with_queue_depth_3() {
    let settings = StreamSettings {
        queue_depth: 3,
        ..StreamSettings::STANDARD
    };
    count_missed_changes("queue depth 3", settings, Holding::Newest);
}

#[test]
#[ignore = "needs a disposable Mac desktop; see the module documentation"]
fn changes_back_to_an_earlier_colour_reach_a_frame_with_queue_depth_8() {
    let settings = StreamSettings {
        queue_depth: 8,
        ..StreamSettings::STANDARD
    };
    count_missed_changes("queue depth 8", settings, Holding::Newest);
}

#[test]
#[ignore = "needs a disposable Mac desktop; see the module documentation"]
fn changes_back_to_an_earlier_colour_reach_a_frame_at_most_60_per_second() {
    let settings = StreamSettings {
        frame_limit: Some(60),
        ..StreamSettings::STANDARD
    };
    count_missed_changes("at most 60 frames/s", settings, Holding::Newest);
}

#[test]
#[ignore = "needs a disposable Mac desktop; see the module documentation"]
fn changes_back_to_an_earlier_colour_reach_a_frame_without_the_cursor() {
    let settings = StreamSettings {
        shows_cursor: false,
        ..StreamSettings::STANDARD
    };
    count_missed_changes("without the cursor", settings, Holding::Newest);
}

/// The pad state each frame a viewer got showed, with when it got it.
#[derive(Default)]
struct ViewerTrace {
    states: Mutex<Vec<(Instant, usize)>>,
    arrived: Condvar,
}

impl ViewerTrace {
    fn sink(self: &Arc<Self>, probe: (u32, u32)) -> FrameSink {
        let trace = Arc::clone(self);
        FrameSink::from_fn(move |frame| {
            let at = probe.1 as usize * frame.stride + probe.0 as usize * 4;
            let pixel = [
                frame.bgra[at],
                frame.bgra[at + 1],
                frame.bgra[at + 2],
                frame.bgra[at + 3],
            ];
            let mut states = trace.states.lock().unwrap_or_else(PoisonError::into_inner);
            states.push((Instant::now(), pad_state_of(pixel)));
            trace.arrived.notify_all();
        })
    }

    /// When the viewer got a frame showing `state` after `since`, waiting at most [`MISS_AFTER`].
    fn wait_for(&self, since: Instant, state: usize) -> Option<Instant> {
        let deadline = since + MISS_AFTER;
        let mut states = self.states.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            if let Some(&(at, _)) = states.iter().find(|&&(at, s)| at >= since && s == state) {
                return Some(at);
            }
            let left = deadline.saturating_duration_since(Instant::now());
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
}

/// Whether injected input is followed by `ScreenFeed`'s check of the picture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AfterInput {
    StreamOnly,
    Checked,
}

/// Clicks, delays, misses and processor time of one way of handling input, summed over the rounds.
#[derive(Default)]
struct CheckTally {
    latencies: Vec<Duration>,
    viewer_misses: usize,
    stale_answers: usize,
    clicks: usize,
    own: Duration,
    server: Duration,
    seconds: f64,
}

/// The way that ships (the stream plus `ScreenFeed`'s check after input) against the stream alone, in alternating
/// rounds of clicks on the pad: how often a viewer and an agent's answer missed the click's effect, how long the
/// viewer waited for it, and the processor time of this process and WindowServer. Only the checked way must never
/// miss.
#[test]
#[ignore = "needs a disposable Mac desktop; see the module documentation"]
fn the_check_after_input_catches_every_missed_change_at_little_cost() {
    const ROUNDS: usize = 4;
    const CLICKS: usize = 50;
    require_disposable_mac();
    let display = main_display().expect("the main display");
    let window = TestWindow::open();
    let pad = window.frame("pad");
    let pad_px = display
        .rect_to_px(pad)
        .expect("the pad is on the main display");
    let probe = (pad_px.x as u32 + 10, pad_px.y as u32 + 10);
    let platform: Arc<dyn Platform> =
        Arc::new(MacPlatform::new(Box::new(Vec::new), Box::new(Vec::new)));
    let feed = ScreenFeed::new(platform);
    let trace = Arc::new(ViewerTrace::default());
    feed.start_viewer(trace.sink(probe))
        .expect("the capture starts");
    let interrupt = Interrupt::new(CancelToken::new());
    let mut injector = Injector::default();
    injector
        .inject(&OsInput::Move(centre(pad)))
        .expect("the pointer moves");
    thread::sleep(Duration::from_millis(300));
    let mut tallies = [
        (AfterInput::StreamOnly, CheckTally::default()),
        (AfterInput::Checked, CheckTally::default()),
    ];
    for _ in 0..ROUNDS {
        for (way, tally) in &mut tallies {
            let (own, server, started) = (
                own_processor_time(),
                processor_time_of("WindowServer"),
                Instant::now(),
            );
            for index in 0..CLICKS {
                let sent = Instant::now();
                if *way == AfterInput::Checked {
                    feed.input_injected();
                }
                click(&mut injector, centre(pad), MouseButton::Left, 1);
                let state = window.next("down")["state"]
                    .as_u64()
                    .expect("the pad's state") as usize;
                match trace.wait_for(sent, state) {
                    Some(at) => tally.latencies.push(at - sent),
                    None => tally.viewer_misses += 1,
                }
                if index % 5 == 4 {
                    // As an act's answer: after the screen settled.
                    thread::sleep(SettleRule::STANDARD.quiet);
                    let answer = feed.latest_frame(WAIT, &interrupt).expect("a picture");
                    let shown = pad_state_of(pixel(&*answer, probe.0, probe.1));
                    tally.stale_answers += usize::from(shown != state);
                }
                thread::sleep(Duration::from_millis(
                    TOGGLE_GAPS_MS[index % TOGGLE_GAPS_MS.len()],
                ));
            }
            tally.clicks += CLICKS;
            tally.own += own_processor_time() - own;
            tally.server += processor_time_of("WindowServer") - server;
            tally.seconds += started.elapsed().as_secs_f64();
        }
    }
    feed.stop_viewer();
    for (way, tally) in &mut tallies {
        let share = |time: Duration| 100.0 * time.as_secs_f64() / tally.seconds;
        report(format!(
            "{way:?}: {} of {} clicks never reached the viewer within {} ms, {} of {} answers showed the pad before \
             the click; click to viewer frame {}; this process {:.1} % of a core, WindowServer {:.1} %",
            tally.viewer_misses,
            tally.clicks,
            MISS_AFTER.as_millis(),
            tally.stale_answers,
            tally.clicks / 5,
            milliseconds(&mut tally.latencies),
            share(tally.own),
            share(tally.server)
        ));
    }
    let checked = &tallies[1].1;
    assert_eq!(
        (checked.viewer_misses, checked.stale_answers),
        (0, 0),
        "with the check after input, every click reaches the viewer and every answer"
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

/// One pixel as macOS's own screenshot tool sees it, to tell a capture problem from a window that did not draw.
fn screenshot_pixel(x: f64, y: f64) -> Option<[u8; 3]> {
    let file = std::env::temp_dir().join(format!("agenthub-probe-{}.bmp", std::process::id()));
    let region = format!("{},{},1,1", x.round(), y.round());
    let made = Command::new("screencapture")
        .args(["-x", "-t", "bmp", "-R", &region])
        .arg(&file)
        .status()
        .ok()?;
    let bmp = std::fs::read(&file).ok().filter(|_| made.success())?;
    let start = u32::from_le_bytes(bmp.get(10..14)?.try_into().ok()?) as usize;
    bmp.get(start..start + 3).map(|p| [p[0], p[1], p[2]])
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
