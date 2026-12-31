//! Checks for a person to run once, by hand, on their own Mac, one at a time. They need Screen Recording for the
//! terminal they run in. Neither injects input or keeps a picture; the answer is the last line, YES or NO.
//!
//! `screencapturekit_delivers_every_change_on_a_still_screen`: does ScreenCaptureKit's stream miss changes on a still
//! screen there, as it does on GitHub's macOS runners? It opens the live tests' window (built with Xcode's command line
//! tools), changes the colour of its pad 30 times with pauses, and records what the stream delivers. The window floats
//! at the top left for about 30 seconds; leave the Mac alone meanwhile.
//!
//! `stop_sharing_ends_the_capture`: does macOS's own Stop Sharing end AgentHub's capture? It starts the capture as a
//! watching viewer would and asks the person to stop it from the menu bar within a minute; it also prints the error
//! code macOS sent, which must be -3817.
//!
//! `losing_screen_recording_ends_viewing`: the same, but the person switches Screen Recording off for the terminal;
//! viewing must end without macOS asking for the permission again. Switch it back on afterwards.
//!
//!   AGENTHUB_HAND_CHECK=this-mac \
//!     cargo test -p agenthub-device --lib mac::hand_check::<name> -- --ignored --nocapture
use std::process::Command;
use std::sync::atomic::Ordering;
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use agenthub_core::host::FrameSink;
use objc2_core_graphics::{CGDisplayCopyDisplayMode, CGDisplayMode, CGMainDisplayID};
use objc2_screen_capture_kit::SCStreamErrorCode;

use super::MacPlatform;
use super::capture::{LAST_STOP_CODE, MacCapture};
use super::display::main_display;
use super::live_tests::{TestWindow, ViewerTrace, pad_state_of, pictures_taken, pixel};
use crate::feed::{CaptureEnded, ScreenFeed};
use crate::platform::{CaptureStream, Platform};

const GATE: &str = "AGENTHUB_HAND_CHECK";
const GATE_VALUE: &str = "this-mac";
const CHANGES: usize = 30;
/// The pause before each change: on the runners, most changes after such a pause were missed.
const PAUSE: Duration = Duration::from_millis(700);
/// A change the stream has not delivered by then counts as missed; it normally takes 10 to 20 ms.
const DEADLINE: Duration = Duration::from_secs(1);

#[test]
#[ignore = "run by hand, once, by the person at this Mac; see the module documentation"]
fn screencapturekit_delivers_every_change_on_a_still_screen() {
    require_consent();
    describe_this_mac();
    let display = main_display().expect("the main display");
    let mut window = TestWindow::open();
    let pad = display
        .rect_to_px(window.frame("pad"))
        .expect("the test window's pad is on the main display");
    let probe = (pad.x as u32 + 10, pad.y as u32 + 10);
    let trace = ViewerTrace::new(probe);
    let capture = MacCapture::start(&display, &[], Arc::clone(&trace) as _)
        .expect("ScreenCaptureKit starts (does this terminal have Screen Recording?)");
    trace.wait_for_first();
    let (mut missed, mut not_drawn) = (0, 0);
    for change in 0..CHANGES {
        thread::sleep(PAUSE);
        let state = (change + 1) % 3;
        let sent = Instant::now();
        window.command(&format!("pad {state}"));
        window.next("painted");
        if trace.wait_for(sent, state, DEADLINE).is_some() {
            continue;
        }
        // Only a change that a separate picture shows on the screen counts as missed by the stream.
        match capture.picture_now() {
            Ok(Some(picture)) if pad_state_of(pixel(&*picture, probe.0, probe.1)) == state => {
                missed += 1
            }
            _ => not_drawn += 1,
        }
    }
    println!(
        "{CHANGES} changes after a pause of {} ms: the stream missed {missed}; {not_drawn} were not on the screen \
         after {} ms either (not counted)",
        PAUSE.as_millis(),
        DEADLINE.as_millis()
    );
    println!(
        "{}",
        if missed > 0 {
            "YES: ScreenCaptureKit's stream missed changes on this Mac, as on the CI runners"
        } else {
            "NO: ScreenCaptureKit's stream delivered every change on this Mac"
        }
    );
}

/// How long the person has to press Stop Sharing.
const STOP_WITHIN: Duration = Duration::from_secs(60);
/// After the stop, how long nothing may arrive or run.
const QUIET_AFTER_STOP: Duration = Duration::from_secs(3);

#[test]
#[ignore = "run by hand, once, by the person at this Mac; see the module documentation"]
fn stop_sharing_ends_the_capture() {
    check_capture_end(
        "click the screen sharing icon in the menu bar (top right) and choose Stop Sharing for this terminal",
        CaptureEnded::StoppedByPerson,
    );
}

#[test]
#[ignore = "run by hand, once, by the person at this Mac; see the module documentation"]
fn losing_screen_recording_ends_viewing() {
    check_capture_end(
        "open System Settings > Privacy & Security > Screen & System Audio Recording and switch this terminal off",
        CaptureEnded::Lost,
    );
}

/// Starts the capture as a watching viewer would, asks the person to end it with `instruction`, and tells whether
/// it ended as `expected` and then nothing captured, ran or asked any more.
fn check_capture_end(instruction: &str, expected: CaptureEnded) {
    require_consent();
    describe_this_mac();
    let platform: Arc<dyn Platform> =
        Arc::new(MacPlatform::new(Box::new(Vec::new), Box::new(Vec::new)));
    let feed = ScreenFeed::new(platform);
    let (ended, end) = mpsc::channel();
    feed.when_capture_ended(move |how| {
        ended.send(how).ok();
    });
    feed.start_viewer(FrameSink::from_fn(|_| {}))
        .expect("the capture starts (does this terminal have Screen Recording?)");
    println!(
        "Now {instruction}, within {} seconds.",
        STOP_WITHIN.as_secs()
    );
    let how = end.recv_timeout(STOP_WITHIN).ok();
    println!(
        "ended: {how:?}; the stream's last stop error code: {} (Stop Sharing should be {})",
        LAST_STOP_CODE.load(Ordering::Relaxed),
        SCStreamErrorCode::UserStopped.0
    );
    if how != Some(expected) {
        feed.stop_viewer();
        println!(
            "NO: AgentHub did not see the capture end as {expected:?} within {} seconds",
            STOP_WITHIN.as_secs()
        );
        return;
    }
    let (frames, pictures) = (feed.frames_received(), pictures_taken());
    thread::sleep(QUIET_AFTER_STOP);
    let quiet = feed.frames_received() == frames
        && pictures_taken() == pictures
        && crate::background::Running::count() == 0
        && feed.capture_method().is_none();
    println!(
        "{}",
        if quiet {
            "YES: the capture ended for good: no frame, no picture, nothing left running (and macOS asked nothing)"
        } else {
            "NO: AgentHub saw the end, but something still captured or ran afterwards"
        }
    );
}

fn require_consent() {
    assert_eq!(
        std::env::var(GATE).as_deref(),
        Ok(GATE_VALUE),
        "these checks record the screen; run them only on purpose, with {GATE}={GATE_VALUE}"
    );
}

/// The macOS version and the main display's refresh rate, which may decide the answer.
fn describe_this_mac() {
    let version = Command::new("sw_vers")
        .arg("-productVersion")
        .output()
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned())
        .unwrap_or_default();
    let refresh = CGDisplayCopyDisplayMode(CGMainDisplayID())
        .map(|mode| CGDisplayMode::refresh_rate(Some(&mode)));
    println!(
        "macOS {version}; main display refresh rate {refresh:?} Hz (0: the display does not say, as built-in ones)"
    );
}
