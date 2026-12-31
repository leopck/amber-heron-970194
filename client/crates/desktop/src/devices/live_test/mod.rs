//! `--overlay-live-test` (debug builds): the overlay's windows on a real desktop, checked as the person meets them.
//! A magenta test window covers the primary display and has the keyboard; then
//! - the frames of `show` let the system's hit test and a real click through to it,
//! - the indicator and the question stay above it after it came to the front again,
//! - none of them takes the keyboard, not even when clicked: a real key press still reaches the test window,
//! - none of them is in the picture this computer's capture (crates/device) sends,
//! - the assistant bar does not open while another device controls this computer, and closes when that starts.
//!
//! It moves the real pointer, types and captures the screen, so it runs only on a disposable machine (the CI
//! runner): it refuses to start unless `AGENTHUB_DEVICE_LIVE_TESTS=disposable-runner` is set. Prints one line per
//! check, adds them to the GitHub job summary when there is one, and exits with 1 when a check failed.
mod os;

use std::io::Write;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use agenthub_core::{
    Call, CallAnswer, CancelToken, Capability, Client, ClientConfig, DeviceHost, DeviceInfo, Event, FrameSink, Platform, PushRegistration,
    SessionEvent, SessionInfo, SessionKind,
};
use agenthub_device::{DesktopHost, OsRect, Question};
use gpui::{
    AnyWindowHandle, App, AppContext, AsyncApp, Bounds, Context, Entity, FocusHandle, FutureExt, InteractiveElement, IntoElement, KeyDownEvent,
    MouseButton, MouseDownEvent, Pixels, Point, Render, Styled, Window, WindowBounds, WindowHandle, WindowOptions, div, point, px, rgb,
};

use super::console::{self, Console};
use super::hosting::question::{ARM_DELAY, Answer};
use super::hosting::windows::OverlayPlaces;
use super::hosting::windows::{self as overlay_windows, WindowNumbers};
use super::hosting::{self, DesktopOverlay, OverlayState, QuestionButtons};
use super::state::{DevicesState, HostState};
use super::{DeviceSettings, assistant};
use crate::theme::Mode;
use os::TopWindow;

const GATE: &str = "AGENTHUB_DEVICE_LIVE_TESTS";
const GATE_VALUE: &str = "disposable-runner";
/// Long enough for windows to appear and the system to route what was injected.
const SETTLE: Duration = Duration::from_millis(800);
const CAPTURE_WAIT: Duration = Duration::from_secs(10);
/// The whole test; a hang fails it.
const LIMIT: Duration = Duration::from_secs(120);
const TARGET_COLOR: u32 = 0xff00ff;
/// Per channel, for the display's colour profile.
const COLOR_TOLERANCE: u8 = 48;
/// A frame of `show`, in window pixels from the primary display's top left, away from the question and indicator.
const MARK: (f32, f32, f32, f32) = (120., 520., 260., 90.);
/// A point this far below the display's top edge lies in the menu bar on macOS.
const TOP_EDGE: f32 = 8.;
/// Where the indicator's middle is, below the display's top edge.
const INDICATOR_MIDDLE: f32 = 60.;
/// How far, in window pixels, an overlay window's edges may be from where it should stand.
const PLACE_TOLERANCE: f32 = 2.;
/// How long a question the device crate asks may take to appear, and how often to look.
const QUESTION_WAIT: Duration = Duration::from_secs(5);
const POLL: Duration = Duration::from_millis(100);
/// Beyond the question's delay before its buttons take clicks.
const ARM_MARGIN: Duration = Duration::from_millis(300);
/// A point of the test window right of and below the question.
const CONTROL_FROM_MIDDLE: (f32, f32) = (420., 320.);
const THIS_ID: &str = "overlay-live-test";
/// Nothing listens there, so the client stays offline.
const CLOSED_PORT: &str = "http://127.0.0.1:9/";

/// Runs the test, or refuses before anything starts when the machine is not marked disposable.
pub fn start() {
    if std::env::var(GATE).as_deref() != Ok(GATE_VALUE) {
        eprintln!(
            "refusing to run: this test moves the real pointer, types and captures the screen. Run it only on a disposable machine, with {GATE}={GATE_VALUE}"
        );
        std::process::exit(2);
    }
    gpui_platform::application().run(run);
}

fn run(cx: &mut App) {
    gpui_component::init(cx);
    crate::theme::set_mode(Mode::Dark, cx);
    cx.spawn(async |cx: &mut AsyncApp| {
        cx.background_executor().timer(LIMIT).await;
        eprintln!("agenthub --overlay-live-test: not done after {LIMIT:?}");
        std::process::exit(1);
    })
    .detach();
    cx.spawn(async |cx: &mut AsyncApp| {
        let checks = match Desk::open(cx).await {
            Ok(desk) => {
                let checks = desk.checks(cx).await;
                let _ = std::fs::remove_dir_all(&desk.data_dir);
                checks
            }
            Err(e) => vec![Check { name: "the test window, the overlay and this computer's capture start", outcome: Err(e) }],
        };
        let failed = report(&checks);
        std::process::exit(i32::from(failed));
    })
    .detach();
}

/// One finding.
struct Check {
    name: &'static str,
    outcome: Result<(), String>,
}

impl Check {
    fn new(name: &'static str, passed: bool, detail: impl FnOnce() -> String) -> Self {
        Self { name, outcome: if passed { Ok(()) } else { Err(detail()) } }
    }
}

/// Prints every check and adds it to the job summary. Returns whether one failed.
fn report(checks: &[Check]) -> bool {
    let lines: Vec<String> = checks
        .iter()
        .map(|check| match &check.outcome {
            Ok(()) => format!("PASS {}", check.name),
            Err(detail) => format!("FAIL {}: {detail}", check.name),
        })
        .collect();
    for line in &lines {
        println!("{line}");
    }
    if let Ok(summary) = std::env::var("GITHUB_STEP_SUMMARY") {
        let appended = std::fs::OpenOptions::new().append(true).create(true).open(summary).and_then(|mut file| {
            writeln!(file, "### Overlay windows on the real desktop")?;
            lines.iter().try_for_each(|line| writeln!(file, "- {line}"))
        });
        if let Err(e) = appended {
            eprintln!("the job summary could not be written: {e}");
        }
    }
    checks.iter().any(|check| check.outcome.is_err())
}

/// The window the overlay must stay above, let clicks through to and leave the keyboard with.
struct TestTarget {
    focus: FocusHandle,
    clicks: usize,
    keys: Vec<String>,
}

impl Render for TestTarget {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .bg(rgb(TARGET_COLOR))
            .track_focus(&self.focus)
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _: &MouseDownEvent, _, _| this.clicks += 1))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, _| this.keys.push(event.keystroke.key.clone())))
    }
}

/// Where the checks look, in window pixels from the primary display's top left.
struct Places {
    display: Bounds<Pixels>,
    mark: Bounds<Pixels>,
    question_middle: Point<Pixels>,
    question_title: Point<Pixels>,
    indicator_middle: Point<Pixels>,
    /// On the test window, away from every overlay window: shows when the capture has the test window in it.
    control: Point<Pixels>,
}

impl Places {
    fn on(display: Bounds<Pixels>) -> Self {
        let (x, y, w, h) = MARK;
        let mark = Bounds { origin: display.origin + point(px(x), px(y)), size: gpui::size(px(w), px(h)) };
        let middle = display.center();
        Self {
            display,
            mark,
            question_middle: middle,
            question_title: point(middle.x, middle.y - px(165.)),
            indicator_middle: point(middle.x, display.origin.y + px(INDICATOR_MIDDLE)),
            control: middle + point(px(CONTROL_FROM_MIDDLE.0), px(CONTROL_FROM_MIDDLE.1)),
        }
    }

    /// A point on the left edge of the frame, where it is drawn.
    fn mark_edge(&self) -> Point<Pixels> {
        point(self.mark.origin.x + px(1.), self.mark.center().y)
    }

    /// A point on the top edge of the frame, away from where the pointer was left: captures show the pointer.
    fn mark_top_edge(&self) -> Point<Pixels> {
        point(self.mark.center().x, self.mark.origin.y + px(1.))
    }
}

/// Everything under test, open on the desktop.
struct Desk {
    target: WindowHandle<TestTarget>,
    overlay: Entity<OverlayState>,
    devices: Entity<DevicesState>,
    host: Arc<DesktopHost>,
    places: Places,
    /// Display pixels per window pixel.
    scale: f32,
    data_dir: PathBuf,
}

impl Desk {
    async fn open(cx: &mut AsyncApp) -> Result<Self, String> {
        let display = cx.update(|cx| cx.primary_display().map(|d| d.bounds())).ok_or("no display")?;
        let target = cx.update(|cx| {
            cx.activate(true);
            let options = WindowOptions { window_bounds: Some(WindowBounds::Windowed(display)), focus: true, ..Default::default() };
            cx.open_window(options, |window, cx| {
                let focus = cx.focus_handle();
                window.focus(&focus, cx);
                cx.new(|_| TestTarget { focus, clicks: 0, keys: Vec::new() })
            })
        });
        let target = target.await.map_err(|e| format!("the test window did not open: {e:#}"))?;
        let data_dir = std::env::temp_dir().join(format!("agenthub-overlay-live-test-{}", std::process::id()));
        let OverlayUnderTest { overlay, devices, host } = cx.update(|cx| open_overlay(&data_dir, cx))?;
        let scale = target.update(cx, |_, window, _| window.scale_factor()).map_err(|e| e.to_string())?;
        cx.background_executor().timer(SETTLE).await;
        Ok(Self { target, overlay, devices, host, places: Places::on(display), scale, data_dir })
    }

    async fn checks(&self, cx: &mut AsyncApp) -> Vec<Check> {
        let mut checks = self.this_computer_may_be_used(cx);
        // First, while nothing else has used this computer: nothing else has started the watch for Esc twice.
        checks.extend(self.approval_first(cx).await);
        checks.extend(self.frames_of_show(cx).await);
        checks.extend(self.indicator_and_question(cx).await);
        checks.extend(self.question_buttons(cx).await);
        checks.extend(self.escape_twice(cx).await);
        checks.extend(self.assistant_bar(cx).await);
        checks
    }

    /// The person is at the screen (the runner's own session, unlocked) and the overlay is complete, so the app does
    /// not block viewers and agents: what blocks them on a real computer must not block them here.
    fn this_computer_may_be_used(&self, cx: &mut AsyncApp) -> Vec<Check> {
        let console = console::current();
        let on_screen = self.overlay.read_with(cx, |overlay, _| overlay.on_screen());
        vec![
            Check::new("this computer sees the person at its screen, unlocked", console == Console::Ours, || format!("it reads {console:?}")),
            Check::new("the overlay counts all its windows as open", on_screen, || "fewer windows than it has".into()),
        ]
    }

    /// An agent's approval question, through the device crate as the server sends it, as the very first thing: no
    /// session is open. Esc twice must refuse it.
    async fn approval_first(&self, cx: &mut AsyncApp) -> Vec<Check> {
        let (host, cancel) = (self.host.clone(), CancelToken::new());
        let (answered, answer) = async_channel::bounded(1);
        let call_cancel = cancel.clone();
        std::thread::spawn(move || {
            let approve = Call::Approve { agent: "Overlay live test".into(), task: "Check that Esc twice refuses this".into() };
            let _ = answered.send_blocking(host.call(approve, call_cancel));
        });
        let asked = self.question_armed(cx).await;
        os::press_escape();
        os::press_escape();
        let answer = answer.recv().with_timeout(SETTLE * 3, cx.background_executor()).await;
        // A call Esc twice did not end would wait for the server's two minutes; end it here.
        cancel.cancel();
        let open = self.overlay.read_with(cx, |overlay, _| overlay.questions.current().is_some());
        let refused = matches!(answer, Ok(Ok(Ok(CallAnswer::Approval(false)) | Err(_))));
        vec![
            Check::new("an agent's approval question, the first thing on this computer, appears", asked, || "no question within 5 s".into()),
            Check::new("Esc twice refuses that first approval question while nothing else uses this computer", refused && !open, || {
                format!("the call ended with {answer:?}; the question is still open: {open}")
            }),
        ]
    }

    /// Waits until a question is open and its buttons take clicks; false when none appears in time.
    async fn question_armed(&self, cx: &mut AsyncApp) -> bool {
        let deadline = Instant::now() + QUESTION_WAIT;
        while Instant::now() < deadline {
            let armed_at = self.overlay.read_with(cx, |overlay, _| overlay.questions.armed_at());
            if armed_at.is_some_and(|at| Instant::now() >= at + ARM_MARGIN) {
                return true;
            }
            cx.background_executor().timer(POLL).await;
        }
        false
    }

    async fn frames_of_show(&self, cx: &mut AsyncApp) -> Vec<Check> {
        let mark = self.os_rect(self.places.mark);
        self.overlay.update(cx, |overlay, cx| overlay.show("Overlay live test".into(), vec![mark], cx));
        self.bring_target_to_front(cx).await;
        let edge = self.places.mark_edge();
        let top = point(self.places.display.center().x, self.places.display.origin.y + px(TOP_EDGE));
        let mut checks = vec![
            self.expect_top(cx, "the system sends a click on a frame of show to the window below", edge, Expected::Target),
            self.expect_top(cx, "the frames of show leave the top edge of the display (the menu bar on macOS) clickable", top, Expected::NotOverlay),
        ];
        let clicks = self.target_state(cx, |target| target.clicks);
        os::click(edge, self.scale);
        cx.background_executor().timer(SETTLE).await;
        let after = self.target_state(cx, |target| target.clicks);
        checks.push(Check::new("a real click on a frame of show lands in the window below", after > clicks, || {
            format!("the test window counted {clicks} clicks before and {after} after")
        }));
        checks.push(self.keyboard_stays(cx, "the frames of show leave the keyboard with the window in front"));
        // Shown again, so the frames are surely on the screen while the capture starts (a `show` ends after 6 s).
        self.overlay.update(cx, |overlay, cx| overlay.show("Overlay live test".into(), vec![mark], cx));
        cx.background_executor().timer(SETTLE).await;
        let top_edge = self.places.mark_top_edge();
        checks.push(self.not_captured(cx, "the frames of show are not in the captured picture", "overlay-capture-frames", &[top_edge]).await);
        checks
    }

    async fn indicator_and_question(&self, cx: &mut AsyncApp) -> Vec<Check> {
        let question = Question::Act { device_sees: vec!["Press \u{201c}Send\u{201d}".into()], agent_says: None, steps_ran: false };
        let answer = RecordedAnswer::default();
        self.overlay.update(cx, |overlay, cx| {
            overlay.set_sessions(vec![SessionInfo { id: 1, from: "Overlay live test".into(), kind: SessionKind::Control }], cx);
            overlay.ask(&question, Box::new(answer.clone()), cx);
        });
        self.bring_target_to_front(cx).await;
        let places = &self.places;
        let mut checks = self.overlay_windows_in_place(cx);
        checks.extend([
            self.expect_top(cx, "the question stays above the window in front", places.question_middle, Expected::Overlay),
            self.expect_top(cx, "the indicator stays above the window in front", places.indicator_middle, Expected::Overlay),
            self.keyboard_stays(cx, "showing the question and the indicator leaves the keyboard with the window in front"),
        ]);
        let keys = self.target_state(cx, |target| target.keys.len());
        os::click(places.question_title, self.scale);
        os::click(places.indicator_middle, self.scale);
        cx.background_executor().timer(SETTLE).await;
        os::press_key();
        cx.background_executor().timer(SETTLE).await;
        let typed = self.target_state(cx, |target| target.keys[keys..].to_vec());
        checks.push(Check::new(
            "after clicks on the question and the indicator, a key press still reaches the window in front",
            typed.iter().any(|key| key == os::PRESSED_KEY),
            || format!("the test window got the keys {typed:?}"),
        ));
        checks.push(self.keyboard_stays(cx, "clicking the question and the indicator leaves the keyboard with the window in front"));
        let points = [places.question_middle, places.indicator_middle];
        let name = "the question and the indicator are not in the captured picture";
        checks.push(self.not_captured(cx, name, "overlay-capture-question", &points).await);
        checks.push(Check::new("clicks beside the buttons leave the question open", answer.given().is_none(), || {
            format!("the question got {:?}", answer.given())
        }));
        self.overlay.update(cx, |overlay, cx| overlay.withdraw(cx));
        checks
    }

    /// Refuse and Allow, each clicked with the mouse on a question of its own, and a key typed right behind the click.
    async fn question_buttons(&self, cx: &mut AsyncApp) -> Vec<Check> {
        let mut checks = Vec::new();
        for button in [Button::Refuse, Button::Allow] {
            let answer = self.open_question(cx).await;
            if matches!(button, Button::Refuse) {
                checks.push(self.buttons_inside_question(cx));
            }
            let Some(buttons) = self.overlay.read_with(cx, |overlay, _| overlay.question_buttons) else {
                checks.push(Check { name: button.answers(), outcome: Err("the question's buttons were never laid out".into()) });
                continue;
            };
            let bounds = button.bounds(&buttons);
            let at = bounds.center();
            let shown_for = self.question_shown_for(cx);
            let keys = self.target_state(cx, |target| target.keys.len());
            // The key right behind the click, as a person types on at once.
            os::click(at, self.scale);
            os::press_key();
            cx.background_executor().timer(SETTLE).await;
            let given = answer.given();
            println!("{button:?}: clicked {at:?}; the button is at {bounds:?}; the question was first drawn {shown_for:?} before; it got {given:?}");
            checks.push(Check::new(button.answers(), given == Some(button.allowed()), || {
                format!("clicked {at:?} on the button at {bounds:?}, {shown_for:?} after the first drawing; the question got {given:?}")
            }));
            let typed = self.target_state(cx, |target| target.keys[keys..].to_vec());
            checks.push(Check::new(button.key_after(), typed.iter().any(|key| key == os::PRESSED_KEY), || {
                format!("the test window got the keys {typed:?}")
            }));
            checks.push(self.keyboard_stays(cx, button.keyboard_after()));
        }
        checks
    }

    /// The overlay windows' bounds as gpui has them, and as the system reports them. Read while no other window of
    /// this app but the test window is open.
    fn overlay_window_bounds(&self, cx: &mut AsyncApp) -> Vec<(Bounds<Pixels>, Option<Bounds<Pixels>>)> {
        let target: AnyWindowHandle = self.target.into();
        let primary_height = self.places.display.size.height;
        cx.update(|cx| {
            cx.windows()
                .into_iter()
                .filter(|&window| window != target)
                .filter_map(|window| window.update(cx, |_, window, _| (window.bounds(), os::system_bounds(window, primary_height))).ok())
                .collect()
        })
    }

    /// Every overlay window stands where it should on the display, at its size, and gpui has the bounds the system
    /// reports, so it lays the window out for its real size.
    fn overlay_windows_in_place(&self, cx: &mut AsyncApp) -> Vec<Check> {
        let places = OverlayPlaces::on(self.places.display);
        let found = self.overlay_window_bounds(cx);
        println!("overlay windows (gpui, system) at {found:?}; they should be at {places:?}");
        let missing: Vec<Bounds<Pixels>> = [places.marks, places.indicator, places.question]
            .into_iter()
            .filter(|wanted| !found.iter().any(|(gpui, _)| same_place(gpui, wanted)))
            .collect();
        let differing: Vec<_> = found.iter().filter(|(gpui, system)| system.is_none_or(|system| !same_place(gpui, &system))).collect();
        vec![
            Check::new("every overlay window stands at its place on the display", missing.is_empty() && found.len() == 3, || {
                format!("no window at {missing:?}; the overlay windows are at {found:?}")
            }),
            Check::new("gpui has the bounds the system reports for every overlay window", differing.is_empty(), || {
                format!("(gpui, system): {differing:?}")
            }),
        ]
    }

    /// Both buttons lie entirely inside the question window, so both can be clicked.
    fn buttons_inside_question(&self, cx: &mut AsyncApp) -> Check {
        let name = "both buttons of the question lie inside its window";
        let Some(buttons) = self.overlay.read_with(cx, |overlay, _| overlay.question_buttons) else {
            return Check { name, outcome: Err("the question's buttons were never laid out".into()) };
        };
        let inside = |b: &Bounds<Pixels>| buttons.window.contains(&b.origin) && buttons.window.contains(&b.bottom_right());
        Check::new(name, inside(&buttons.allow) && inside(&buttons.refuse), || format!("{buttons:?}"))
    }

    /// Esc pressed twice while a question is open and another device controls this computer.
    async fn escape_twice(&self, cx: &mut AsyncApp) -> Vec<Check> {
        self.host.session_changed(&[SessionInfo { id: 3, from: "Overlay live test".into(), kind: SessionKind::Control }]);
        let answer = self.open_question(cx).await;
        os::press_escape();
        os::press_escape();
        cx.background_executor().timer(SETTLE).await;
        let given = answer.given();
        let notice = self.overlay.read_with(cx, |overlay, _| overlay.notice);
        self.host.session_changed(&[]);
        vec![
            Check::new("Esc twice refuses the open question", given == Some(false), || format!("the question got {given:?}")),
            Check::new("Esc twice says that everything stopped", notice.is_some(), || "no notice".into()),
        ]
    }

    /// Asks a new question with the test window in front, and waits until its buttons take clicks.
    async fn open_question(&self, cx: &mut AsyncApp) -> RecordedAnswer {
        let question = Question::Act { device_sees: vec!["Press \u{201c}Send\u{201d}".into()], agent_says: None, steps_ran: false };
        let answer = RecordedAnswer::default();
        self.overlay.update(cx, |overlay, cx| overlay.ask(&question, Box::new(answer.clone()), cx));
        self.bring_target_to_front(cx).await;
        let armed_at = self.overlay.read_with(cx, |overlay, _| overlay.questions.armed_at());
        if let Some(at) = armed_at {
            cx.background_executor().timer(at.saturating_duration_since(Instant::now()) + ARM_MARGIN).await;
        }
        answer
    }

    /// How long ago the open question was first drawn.
    fn question_shown_for(&self, cx: &mut AsyncApp) -> Option<Duration> {
        let armed_at = self.overlay.read_with(cx, |overlay, _| overlay.questions.armed_at())?;
        Some(Instant::now().saturating_duration_since(armed_at.checked_sub(ARM_DELAY)?))
    }

    async fn assistant_bar(&self, cx: &mut AsyncApp) -> Vec<Check> {
        let controlled = vec![SessionInfo { id: 2, from: "Overlay live test".into(), kind: SessionKind::Control }];
        let windows = cx.update(|cx| cx.windows().len());
        self.set_hosting(controlled.clone(), cx);
        cx.update(|cx| assistant::bar::toggle(&self.devices, cx));
        cx.background_executor().timer(SETTLE).await;
        let opened = cx.update(|cx| cx.windows().len()) - windows;
        let mut checks = vec![Check::new(
            "the assistant bar does not open while another device controls this computer",
            opened == 0 && !self.bar_open(cx),
            || format!("{opened} windows opened"),
        )];
        self.set_hosting(Vec::new(), cx);
        cx.update(|cx| assistant::bar::toggle(&self.devices, cx));
        cx.background_executor().timer(SETTLE).await;
        checks.push(Check::new("the assistant bar opens when nobody controls this computer", self.bar_open(cx), || "it stayed closed".into()));
        let bar_keyboard = self.bar_has_keyboard(cx);
        checks.push(Check::new("the assistant bar takes the keyboard when it opens", bar_keyboard, || "another window kept it".into()));
        self.set_hosting(controlled, cx);
        cx.background_executor().timer(SETTLE).await;
        checks.push(Check::new("the assistant bar closes when another device starts controlling this computer", !self.bar_open(cx), || {
            "it stayed open".into()
        }));
        checks
    }

    fn set_hosting(&self, sessions: Vec<SessionInfo>, cx: &mut AsyncApp) {
        self.devices.update(cx, |devices, cx| devices.on_event(&Event::Session(SessionEvent::Hosting(sessions)), cx));
    }

    fn bar_open(&self, cx: &mut AsyncApp) -> bool {
        cx.update(|cx| self.devices.read(cx).assistant.read(cx).bar().is_some())
    }

    fn bar_has_keyboard(&self, cx: &mut AsyncApp) -> bool {
        let bar = cx.update(|cx| self.devices.read(cx).assistant.read(cx).bar());
        bar.and_then(|bar| bar.update(cx, |_, window, _| window.is_window_active()).ok()).unwrap_or(false)
    }

    async fn bring_target_to_front(&self, cx: &mut AsyncApp) {
        cx.update(|cx| cx.activate(true));
        self.target
            .update(cx, |target, window, cx| {
                window.activate_window();
                window.focus(&target.focus, cx);
            })
            .ok();
        cx.background_executor().timer(SETTLE).await;
    }

    fn target_state<R>(&self, cx: &mut AsyncApp, read: impl FnOnce(&TestTarget) -> R) -> R {
        let target = self.target.update(cx, |_, _, cx| cx.entity()).expect("the test window stays open");
        cx.update(|cx| read(target.read(cx)))
    }

    /// The rectangle in the units `show` gets from crates/device: window pixels on macOS, display pixels on Windows.
    fn os_rect(&self, bounds: Bounds<Pixels>) -> OsRect {
        let units = if cfg!(windows) { f64::from(self.scale) } else { 1. };
        let at = |v: Pixels| f64::from(f32::from(v)) * units;
        OsRect { x: at(bounds.origin.x), y: at(bounds.origin.y), w: at(bounds.size.width), h: at(bounds.size.height) }
    }

    fn expect_top(&self, cx: &mut AsyncApp, name: &'static str, at: Point<Pixels>, expected: Expected) -> Check {
        let target = self.target.update(cx, |_, window, _| os::window_id(window)).ok().flatten();
        let top = os::top_window_at(at, self.places.display.size.height, self.scale);
        let passed = match (expected, top) {
            (Expected::Target, Some(top)) => Some(top.id) == target,
            (Expected::Overlay, Some(TopWindow { id, own })) => own && Some(id) != target,
            (Expected::NotOverlay, Some(TopWindow { id, own })) => !own || Some(id) == target,
            (_, None) => false,
        };
        Check::new(name, passed, || format!("at {at:?} the system names {top:?}; the test window is {target:?}"))
    }

    /// The test window has the keyboard and no other window of this app does.
    fn keyboard_stays(&self, cx: &mut AsyncApp, name: &'static str) -> Check {
        let target: AnyWindowHandle = self.target.into();
        let (target_active, others_active) = cx.update(|cx| {
            let active = |window: AnyWindowHandle, cx: &mut App| window.update(cx, |_, window, _| window.is_window_active()).unwrap_or(false);
            let others = cx.windows().into_iter().filter(|&window| window != target).filter(|&window| active(window, cx)).count();
            (active(target, cx), others)
        });
        Check::new(name, target_active && others_active == 0, || {
            format!("the test window has the keyboard: {target_active}; other windows of this app with it: {others_active}")
        })
    }

    /// Checks that the capture shows the test window at `points`; when it does not, saves the picture as `file`.
    async fn not_captured(&self, cx: &mut AsyncApp, name: &'static str, file: &str, points: &[Point<Pixels>]) -> Check {
        let captured = self.captured_colors(cx, &[&[self.places.control], points].concat()).await;
        let outcome = captured.and_then(|(colors, picture)| {
            if colors.iter().all(|&color| near(color, TARGET_COLOR)) {
                return Ok(());
            }
            let saved = save_for_ci(&picture, file).map_or_else(|e| format!("; the picture was not saved: {e}"), |path| format!("; picture: {path}"));
            Err(format!("the capture shows {colors:06x?} at {points:?} where the test window is {TARGET_COLOR:06x}{saved}"))
        });
        Check { name, outcome }
    }

    /// The colours this computer's capture sends at `points`, from its first picture.
    async fn captured_colors(&self, cx: &mut AsyncApp, points: &[Point<Pixels>]) -> Result<(Vec<u32>, Picture), String> {
        let display = self.places.display;
        let shares: Vec<(f32, f32)> = points
            .iter()
            .map(|p| {
                (
                    f32::from(p.x - display.origin.x) / f32::from(display.size.width),
                    f32::from(p.y - display.origin.y) / f32::from(display.size.height),
                )
            })
            .collect();
        let (sender, received) = async_channel::unbounded();
        let kept = AtomicBool::new(false);
        let sink = FrameSink::from_fn(move |frame| {
            let colors: Vec<u32> = shares.iter().map(|&(x, y)| pixel(frame, x, y)).collect();
            // Only the first picture that shows the test window is kept: it is the one the check reads.
            let picture = (near(colors[0], TARGET_COLOR) && !kept.swap(true, Ordering::SeqCst)).then(|| Picture::of(frame));
            let _ = sender.try_send((colors, picture));
        });
        self.host.start_capture(sink).map_err(|e| format!("the capture did not start: {e}"))?;
        let colors = first_picture_with_target(&received, cx).await;
        self.host.stop_capture();
        colors
    }
}

/// A button of the question.
#[derive(Clone, Copy, Debug)]
enum Button {
    Refuse,
    Allow,
}

impl Button {
    fn bounds(self, buttons: &QuestionButtons) -> Bounds<Pixels> {
        match self {
            Self::Refuse => buttons.refuse,
            Self::Allow => buttons.allow,
        }
    }

    fn allowed(self) -> bool {
        matches!(self, Self::Allow)
    }

    fn answers(self) -> &'static str {
        match self {
            Self::Refuse => "a click on Refuse refuses the question",
            Self::Allow => "a click on Allow allows the question",
        }
    }

    fn key_after(self) -> &'static str {
        match self {
            Self::Refuse => "a key typed right after the click on Refuse reaches the window in front",
            Self::Allow => "a key typed right after the click on Allow reaches the window in front",
        }
    }

    fn keyboard_after(self) -> &'static str {
        match self {
            Self::Refuse => "a click on Refuse leaves the keyboard with the window in front",
            Self::Allow => "a click on Allow leaves the keyboard with the window in front",
        }
    }
}

#[derive(Clone, Copy)]
enum Expected {
    /// The test window: the overlay lets the click through.
    Target,
    /// One of the overlay's windows, above the test window.
    Overlay,
    /// Whatever the system has there without the overlay (the menu bar on macOS, the test window on Windows): the
    /// overlay lets the click through.
    NotOverlay,
}

/// The answer a click gave the question.
#[derive(Clone, Default)]
struct RecordedAnswer(Arc<Mutex<Option<bool>>>);

impl RecordedAnswer {
    fn given(&self) -> Option<bool> {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Answer for RecordedAnswer {
    fn give(self: Box<Self>, allowed: bool) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(allowed);
    }
}

/// The colours at the asked points of the first picture whose first point (the control point) shows the test window:
/// the first pictures of a capture may still show the screen from before it.
async fn first_picture_with_target(
    pictures: &async_channel::Receiver<(Vec<u32>, Option<Picture>)>,
    cx: &mut AsyncApp,
) -> Result<(Vec<u32>, Picture), String> {
    let deadline = Instant::now() + CAPTURE_WAIT;
    let mut control = None;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        match pictures.recv().with_timeout(left, cx.background_executor()).await {
            Ok(Ok((colors, Some(picture)))) => return Ok((colors[1..].to_vec(), picture)),
            Ok(Ok((colors, None))) => control = Some(colors[0]),
            Ok(Err(_)) | Err(_) => break,
        }
    }
    Err(match control {
        Some(color) => format!("in {CAPTURE_WAIT:?} no picture showed the test window: {color:06x} where it is"),
        None => format!("no picture within {CAPTURE_WAIT:?}"),
    })
}

/// The overlay's windows and state, with this computer's host and the devices state that opens the assistant bar.
struct OverlayUnderTest {
    overlay: Entity<OverlayState>,
    devices: Entity<DevicesState>,
    host: Arc<DesktopHost>,
}

fn open_overlay(data_dir: &std::path::Path, cx: &mut App) -> Result<OverlayUnderTest, String> {
    let overlay = cx.new(|_| OverlayState::default());
    let numbers: WindowNumbers = Arc::default();
    overlay_windows::open(&overlay, &numbers, Arc::new(|_: &mut App| {}), cx).map_err(|e| e.to_string())?;
    let device = DeviceInfo {
        id: THIS_ID.into(),
        name: "Overlay live test".into(),
        platform: if cfg!(windows) { Platform::Windows } else { Platform::Mac },
        caps: vec![Capability::Screen, Capability::Input, Capability::Elements],
        allow_control: true,
        allow_agents: true,
        push: PushRegistration::Keep,
    };
    let closed_port = CLOSED_PORT.parse().map_err(|e| format!("{e}"))?;
    let client = Client::new(ClientConfig::new(closed_port, data_dir.to_path_buf(), device), |_| {}).map_err(|e| e.to_string())?;
    let (desktop_overlay, requests) = DesktopOverlay::new(client.agent_stopper(), numbers);
    let host = Arc::new(DesktopHost::new(Arc::new(desktop_overlay)).map_err(|e| format!("this computer's host did not start: {e}"))?);
    let settings = DeviceSettings { id: THIS_ID.into(), name: "Overlay live test".into(), allow_control: true, allow_agents: true };
    let devices = cx.new(|cx| DevicesState::new(client, settings, Rc::new(|_, _| {}), HostState::Ready(host.clone()), overlay.clone(), cx));
    // As in the app: what the device crate tells the overlay (Esc twice) reaches it through the devices state.
    hosting::forward_requests(requests, devices.downgrade(), cx);
    Ok(OverlayUnderTest { overlay, devices, host })
}

/// A captured picture, kept for the job's artifacts when a check fails.
struct Picture {
    width: u32,
    height: u32,
    /// BGRA rows, packed.
    bgra: Vec<u8>,
}

impl Picture {
    fn of(frame: &agenthub_core::screen::Frame<'_>) -> Self {
        let row = frame.width as usize * 4;
        let bgra = (0..frame.height as usize).flat_map(|y| &frame.bgra[y * frame.stride..y * frame.stride + row]).copied().collect();
        Self { width: frame.width, height: frame.height, bgra }
    }

    /// An uncompressed 24-bit BMP, which needs no image encoder.
    fn bmp(&self) -> Vec<u8> {
        let (width, height) = (self.width as usize, self.height as usize);
        let row = (width * 3).next_multiple_of(4);
        let size = BMP_HEADER + row * height;
        let mut file = Vec::with_capacity(size);
        file.extend_from_slice(b"BM");
        file.extend_from_slice(&(size as u32).to_le_bytes());
        file.extend_from_slice(&[0; 4]);
        file.extend_from_slice(&(BMP_HEADER as u32).to_le_bytes());
        file.extend_from_slice(&40u32.to_le_bytes());
        file.extend_from_slice(&(self.width as i32).to_le_bytes());
        // Negative: the rows run from the top.
        file.extend_from_slice(&(-(self.height as i32)).to_le_bytes());
        file.extend_from_slice(&1u16.to_le_bytes());
        file.extend_from_slice(&24u16.to_le_bytes());
        file.extend_from_slice(&[0; 24]);
        for pixels in self.bgra.chunks_exact(width * 4) {
            let start = file.len();
            file.extend(pixels.as_chunks::<4>().0.iter().flat_map(|&[blue, green, red, _]| [blue, green, red]));
            file.resize(start + row, 0);
        }
        file
    }
}

/// The BMP file header and the BITMAPINFOHEADER.
const BMP_HEADER: usize = 54;

/// Saves `picture` where the CI job uploads its pictures (`$RUNNER_TEMP/pictures`).
fn save_for_ci(picture: &Picture, file: &str) -> Result<String, String> {
    let dir = std::env::var_os("RUNNER_TEMP").map(|temp| PathBuf::from(temp).join("pictures")).ok_or("not on a CI runner")?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join(format!("{file}.bmp"));
    std::fs::write(&path, picture.bmp()).map_err(|e| e.to_string())?;
    Ok(path.display().to_string())
}

fn same_place(a: &Bounds<Pixels>, b: &Bounds<Pixels>) -> bool {
    let close = |x: Pixels, y: Pixels| f32::from(x - y).abs() <= PLACE_TOLERANCE;
    close(a.origin.x, b.origin.x) && close(a.origin.y, b.origin.y) && close(a.size.width, b.size.width) && close(a.size.height, b.size.height)
}

/// The colour (0xRRGGBB) at a share of the frame's width and height.
fn pixel(frame: &agenthub_core::screen::Frame<'_>, x: f32, y: f32) -> u32 {
    let column = ((x * frame.width as f32) as usize).min(frame.width.saturating_sub(1) as usize);
    let row = ((y * frame.height as f32) as usize).min(frame.height.saturating_sub(1) as usize);
    let at = row * frame.stride + column * 4;
    let [blue, green, red] = [frame.bgra[at], frame.bgra[at + 1], frame.bgra[at + 2]];
    u32::from_be_bytes([0, red, green, blue])
}

fn near(color: u32, expected: u32) -> bool {
    let channels = |c: u32| c.to_be_bytes();
    channels(color).iter().zip(channels(expected)).all(|(&a, b)| a.abs_diff(b) <= COLOR_TOLERANCE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_colour_profile_shift_still_counts_as_the_test_window() {
        assert!(near(0xf0_10_e8, TARGET_COLOR));
        assert!(!near(0x20_22_28, TARGET_COLOR), "the overlay's dark panel");
    }
}
