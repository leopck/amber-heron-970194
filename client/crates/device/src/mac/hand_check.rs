//! A check for a person to run once, by hand, on their own Mac: does ScreenCaptureKit's stream miss changes on a
//! still screen there, as it does on GitHub's macOS runners? It opens the live tests' window, changes the colour of
//! its pad 30 times with pauses, and records what the stream delivers. It injects no input and keeps no picture. It
//! needs Screen Recording for the terminal it runs in, and Xcode's command line tools (to build the window). The
//! window floats at the top left for about 30 seconds; leave the Mac alone meanwhile.
//!
//!   AGENTHUB_HAND_CHECK=this-mac \
//!     cargo test -p agenthub-device --lib mac::hand_check -- --ignored --nocapture
//!
//! The answer is the last line: YES (the stream missed changes here, as on the runners) or NO.
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

use objc2_core_graphics::{CGDisplayCopyDisplayMode, CGDisplayMode, CGMainDisplayID};

use super::capture::MacCapture;
use super::display::main_display;
use super::live_tests::{TestWindow, ViewerTrace, pad_state_of, pixel};
use crate::platform::CaptureStream;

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
    assert_eq!(
        std::env::var(GATE).as_deref(),
        Ok(GATE_VALUE),
        "this check opens a window and records the screen for 30 seconds; run it only on purpose, with \
         {GATE}={GATE_VALUE}"
    );
    describe_this_mac();
    let display = main_display().expect("the main display");
    let mut window = TestWindow::open();
    let pad = display
        .rect_to_px(window.frame("pad"))
        .expect("the test window's pad is on the main display");
    let probe = (pad.x as u32 + 10, pad.y as u32 + 10);
    let trace = ViewerTrace::new(probe);
    let capture = MacCapture::start(&display, &[], std::sync::Arc::clone(&trace) as _)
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
