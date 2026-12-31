//! The call flow of [`DesktopHost`] against a fake platform and a fake overlay: what runs, in which order, and
//! what stops it.
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use agenthub_core::host::FrameSink;
use agenthub_core::host::{
    Action, Call, CallAnswer, CancelToken, DeviceHost, Mark, MouseButton, ScreenAnswer,
    SessionInfo, SessionKind, Target,
};
use agenthub_core::screen::{Frame, Rect};

use crate::calls::Timing;
use crate::clock::{Clock, SystemClock};
use crate::elements::{RawElement, Role};
use crate::error::{DeviceError, Result, StopReason};
use crate::feed::{ScreenFeed, SettleRule};
use crate::geometry::{Display, DisplayId, OsPoint, OsRect, PxSize};
use crate::host::DesktopHost;
use crate::interrupt::Interrupt;
use crate::keys::{KeyCode, KeyCombo};
use crate::overlay::{ConfirmReply, Overlay, Question};
use crate::plan::Pauses;
use crate::platform::{
    CaptureMethod, CaptureStream, CapturedFrame, Focus, Foreground, FrameReceiver, KeyKind,
    OpenTarget, OsInput, Permission, Permissions, PersonInput, PersonWatch, Platform, StreamEnd,
};

const DISPLAY: Display = Display {
    id: DisplayId(1),
    origin: OsPoint { x: 0.0, y: 0.0 },
    size: PxSize {
        width: 64,
        height: 40,
    },
    scale: 2.0,
};
const SETTLE: SettleRule = SettleRule {
    quiet: Duration::from_millis(40),
    longest: Duration::from_millis(400),
};
const TIMING: Timing = Timing {
    settle: SETTLE,
    first_frame: Duration::from_secs(2),
    pauses: Pauses {
        press: Duration::ZERO,
        between_actions: Duration::ZERO,
    },
};
/// Comfortably longer than any of the waits above, for "this did not hang" checks.
const PROMPTLY: Duration = Duration::from_secs(2);

// ---------------------------------------------------------------- fake platform

#[derive(Clone, Debug, PartialEq)]
enum Did {
    Inject(OsInput),
    Open(OpenTarget),
    StartCapture,
    StopCapture,
    RequestPermission(Permission),
    WatchPerson,
}

type InputReaction = Arc<dyn Fn(&OsInput) + Send + Sync>;

#[derive(Default)]
struct FakeState {
    did: Vec<Did>,
    receiver: Option<Arc<dyn FrameReceiver>>,
    person: Option<Arc<dyn Fn(PersonInput) + Send + Sync>>,
    /// Called with each injected event, to play the screen or the person reacting to it.
    on_inject: Option<InputReaction>,
    /// Makes the next start of a capture wait until something is sent, as macOS's permission dialog would.
    start_gate: Option<mpsc::Receiver<()>>,
    /// Makes this many next starts of a capture fail.
    failing_starts: usize,
    /// Every start of a capture tried, failed or not.
    start_attempts: usize,
}

struct FakePlatform {
    state: Mutex<FakeState>,
    permissions: Mutex<Permissions>,
    /// What foreground() lists and element_at() finds; tests change it to make buttons appear.
    elements: Mutex<Vec<RawElement>>,
    focus: Mutex<Focus>,
    /// The shared display, which tests change as a new monitor or resolution would.
    display: Mutex<Display>,
    /// Makes focus() or element_at() fail, as when an app does not answer in time.
    blind: Mutex<Option<Blind>>,
    /// The value of every pixel the screen shows, whether the capture reported it or not.
    screen: Mutex<u8>,
    /// How many pictures were taken apart from the capture.
    pictures: AtomicUsize,
    /// How many small ones.
    small_pictures: AtomicUsize,
    /// Whether taking a picture makes the capture deliver a frame and then stall, as ScreenCaptureKit's stream does
    /// on a still screen.
    stalls_after_pictures: std::sync::atomic::AtomicBool,
}

/// The pixel value of the fake screen before anything changes it.
const FIRST_SCREEN: u8 = 200;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Blind {
    Focus,
    ElementAt,
}

const NO_ANSWER: &str = "the app did not answer in time";

impl FakePlatform {
    fn new(elements: Vec<RawElement>) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::default(),
            permissions: Mutex::new(Permissions {
                screen_capture: true,
                control: true,
            }),
            elements: Mutex::new(elements),
            blind: Mutex::default(),
            focus: Mutex::new(Focus {
                app: Some("Mail".into()),
                ..Focus::default()
            }),
            display: Mutex::new(DISPLAY),
            screen: Mutex::new(FIRST_SCREEN),
            pictures: AtomicUsize::new(0),
            small_pictures: AtomicUsize::new(0),
            stalls_after_pictures: std::sync::atomic::AtomicBool::new(false),
        })
    }

    fn screen(&self) -> u8 {
        *self.screen.lock().unwrap()
    }

    /// A change the capture misses: the screen shows `value`, but no frame says so.
    fn change_screen_unreported(&self, value: u8) {
        *self.screen.lock().unwrap() = value;
    }

    /// A change to `value` that the capture reports.
    fn repaint_screen(&self, value: u8) {
        self.change_screen_unreported(value);
        self.change_screen_at(Some(vec![Rect::new(0, 0, 8, 8)]));
    }

    fn pictures(&self) -> usize {
        self.pictures.load(Ordering::SeqCst)
    }

    fn small_pictures(&self) -> usize {
        self.small_pictures.load(Ordering::SeqCst)
    }

    fn lock(&self) -> MutexGuard<'_, FakeState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn did(&self) -> Vec<Did> {
        self.lock().did.clone()
    }

    fn injected(&self) -> Vec<OsInput> {
        self.did()
            .into_iter()
            .filter_map(|d| {
                if let Did::Inject(input) = d {
                    Some(input)
                } else {
                    None
                }
            })
            .collect()
    }

    /// A changed screen, as the OS would deliver it.
    fn change_screen(&self) {
        self.change_screen_at(None);
    }

    /// A changed screen with the rectangles the OS says changed.
    fn change_screen_at(&self, dirty: Option<Vec<Rect>>) {
        let receiver = self.lock().receiver.clone();
        if let Some(receiver) = receiver {
            receiver.receive(Arc::new(FakeFrame::filled(self.screen(), dirty)));
        }
    }

    /// The capture's stream ends by itself.
    fn end_stream(&self, end: StreamEnd) {
        let receiver = self.lock().receiver.clone();
        if let Some(receiver) = receiver {
            receiver.stream_ended(end);
        }
    }

    fn starts(&self) -> usize {
        self.did()
            .iter()
            .filter(|d| **d == Did::StartCapture)
            .count()
    }

    /// The stream went quiet, as ScreenCaptureKit's does when it missed a change.
    fn stall(&self) {
        let receiver = self.lock().receiver.clone();
        if let Some(receiver) = receiver {
            receiver.stalled();
        }
    }

    /// The person's own input, as the platform's watch would report it.
    fn person(&self, input: PersonInput) {
        let report = self.lock().person.clone();
        if let Some(report) = report {
            report(input);
        }
    }

    fn is_watching(&self) -> bool {
        self.lock().person.is_some()
    }

    fn react_to_input(&self, reaction: impl Fn(&OsInput) + Send + Sync + 'static) {
        self.lock().on_inject = Some(Arc::new(reaction));
    }
}

/// A running fake capture, with the receiver it delivers to.
struct FakeCapture(Arc<FakePlatform>, Arc<dyn FrameReceiver>);

impl CaptureStream for FakeCapture {
    fn method(&self) -> CaptureMethod {
        CaptureMethod::ScreenCaptureKit
    }

    fn picture_now(&self) -> Result<Option<Arc<dyn CapturedFrame>>> {
        self.0.pictures.fetch_add(1, Ordering::SeqCst);
        Ok(Some(Arc::new(FakeFrame::filled(self.0.screen(), None))))
    }

    fn small_picture(&self) -> Result<Option<Arc<dyn CapturedFrame>>> {
        self.0.small_pictures.fetch_add(1, Ordering::SeqCst);
        if self.0.stalls_after_pictures.load(Ordering::SeqCst) {
            self.0.change_screen_at(Some(Vec::new()));
            self.0.stall();
        }
        Ok(Some(Arc::new(FakeFrame::filled(self.0.screen(), None))))
    }
}

impl Drop for FakeCapture {
    fn drop(&mut self) {
        let mut state = self.0.lock();
        // A capture started meanwhile, to replace this one, keeps its receiver.
        if state
            .receiver
            .as_ref()
            .is_some_and(|receiver| Arc::ptr_eq(receiver, &self.1))
        {
            state.receiver = None;
        }
        state.did.push(Did::StopCapture);
    }
}

struct FakeWatch(Arc<FakePlatform>);

impl PersonWatch for FakeWatch {}

impl Drop for FakeWatch {
    fn drop(&mut self) {
        self.0.lock().person = None;
    }
}

/// `Platform` for an `Arc<FakePlatform>`, so captures and watches can point back at it.
struct Shared(Arc<FakePlatform>);

impl Platform for Shared {
    fn permissions(&self) -> Permissions {
        *self.0.permissions.lock().unwrap()
    }

    fn request_permission(&self, permission: Permission) {
        self.0.lock().did.push(Did::RequestPermission(permission));
    }

    fn display(&self) -> Result<Display> {
        Ok(*self.0.display.lock().unwrap())
    }

    fn start_capture(
        &self,
        _: &Display,
        frames: Arc<dyn FrameReceiver>,
    ) -> Result<Box<dyn CaptureStream>> {
        let gate = self.0.lock().start_gate.take();
        if let Some(gate) = gate {
            gate.recv().ok();
        }
        {
            let mut state = self.0.lock();
            state.start_attempts += 1;
            if state.failing_starts > 0 {
                state.failing_starts -= 1;
                return Err(DeviceError::os("SCStream.startCapture", "refused"));
            }
            state.receiver = Some(Arc::clone(&frames));
            state.did.push(Did::StartCapture);
        }
        frames.receive(Arc::new(FakeFrame::filled(self.0.screen(), None)));
        Ok(Box::new(FakeCapture(Arc::clone(&self.0), frames)))
    }

    fn inject(&self, events: &[OsInput]) -> Result<()> {
        for event in events {
            let reaction = {
                let mut state = self.0.lock();
                state.did.push(Did::Inject(event.clone()));
                state.on_inject.clone()
            };
            if let Some(reaction) = reaction {
                reaction(event);
            }
        }
        Ok(())
    }

    fn foreground(&self, _: &Display, limit: usize) -> Result<Foreground> {
        let elements = self
            .0
            .elements
            .lock()
            .unwrap()
            .iter()
            .take(limit)
            .cloned()
            .collect();
        Ok(Foreground {
            app: Some("Mail".into()),
            title: Some("Inbox".into()),
            elements,
        })
    }

    fn focus(&self) -> Result<Focus> {
        if *self.0.blind.lock().unwrap() == Some(Blind::Focus) {
            return Err(DeviceError::os("focus", NO_ANSWER));
        }
        Ok(self.0.focus.lock().unwrap().clone())
    }

    fn element_at(&self, at: OsPoint) -> Result<Option<RawElement>> {
        if *self.0.blind.lock().unwrap() == Some(Blind::ElementAt) {
            return Err(DeviceError::os("element_at", NO_ANSWER));
        }
        let inside =
            |r: &OsRect| at.x >= r.x && at.y >= r.y && at.x < r.x + r.w && at.y < r.y + r.h;
        Ok(self
            .0
            .elements
            .lock()
            .unwrap()
            .iter()
            .find(|e| inside(&e.frame))
            .cloned())
    }

    /// Opening an app brings it to the front, as on a real desktop.
    fn open(&self, target: &OpenTarget) -> Result<()> {
        self.0.lock().did.push(Did::Open(target.clone()));
        if let OpenTarget::App(name) = target {
            *self.0.focus.lock().unwrap() = Focus {
                app: Some(name.clone()),
                executable: Some(name.clone()),
                ..Focus::default()
            };
        }
        Ok(())
    }

    fn watch_person(
        &self,
        report: Arc<dyn Fn(PersonInput) + Send + Sync>,
    ) -> Result<Box<dyn PersonWatch>> {
        let mut state = self.0.lock();
        state.person = Some(report);
        state.did.push(Did::WatchPerson);
        Ok(Box::new(FakeWatch(Arc::clone(&self.0))))
    }
}

struct FakeFrame {
    bgra: Vec<u8>,
    dirty: Option<Vec<Rect>>,
}

impl FakeFrame {
    /// Every pixel `value`; `dirty` as the capture reports it.
    fn filled(value: u8, dirty: Option<Vec<Rect>>) -> Self {
        Self {
            bgra: vec![value; (DISPLAY.size.width * DISPLAY.size.height * 4) as usize],
            dirty,
        }
    }
}

impl CapturedFrame for FakeFrame {
    fn frame(&self) -> Frame<'_> {
        let PxSize { width, height } = DISPLAY.size;
        Frame {
            width,
            height,
            stride: width as usize * 4,
            bgra: &self.bgra,
            dirty: self.dirty.as_deref(),
        }
    }
}

// ---------------------------------------------------------------- fake overlay

#[derive(Clone, Copy, PartialEq, Eq)]
enum Answer {
    Allow,
    Refuse,
    /// Keeps the question open until it is withdrawn.
    Never,
}

struct FakeOverlay {
    answer: Answer,
    questions: Mutex<Vec<Question>>,
    open_reply: Mutex<Option<ConfirmReply>>,
    withdrawn: AtomicUsize,
    stopped: Mutex<Vec<StopReason>>,
    viewers_lost: AtomicUsize,
    /// Whether one of the app's own windows has the keyboard.
    keyboard: std::sync::atomic::AtomicBool,
    shown: Mutex<Vec<(String, Vec<OsRect>)>>,
}

impl FakeOverlay {
    fn new(answer: Answer) -> Arc<Self> {
        Arc::new(Self {
            answer,
            questions: Mutex::default(),
            open_reply: Mutex::default(),
            withdrawn: AtomicUsize::new(0),
            viewers_lost: AtomicUsize::new(0),
            stopped: Mutex::default(),
            keyboard: std::sync::atomic::AtomicBool::new(false),
            shown: Mutex::default(),
        })
    }

    fn questions(&self) -> Vec<Question> {
        self.questions.lock().unwrap().clone()
    }

    fn stopped(&self) -> Vec<StopReason> {
        self.stopped.lock().unwrap().clone()
    }

    /// Answers the open question as the person would.
    fn answer_open(&self, allow: bool) {
        let reply = self
            .open_reply
            .lock()
            .unwrap()
            .take()
            .expect("a question is open");
        if allow { reply.allow() } else { reply.refuse() }
    }
}

impl Overlay for FakeOverlay {
    fn show(&self, text: &str, marks: &[OsRect]) {
        self.shown
            .lock()
            .unwrap()
            .push((text.to_owned(), marks.to_vec()));
    }

    fn ask(&self, question: Question, reply: ConfirmReply) {
        self.questions.lock().unwrap().push(question);
        match self.answer {
            Answer::Allow => reply.allow(),
            Answer::Refuse => reply.refuse(),
            Answer::Never => *self.open_reply.lock().unwrap() = Some(reply),
        }
    }

    fn withdraw_question(&self) {
        self.open_reply.lock().unwrap().take();
        self.withdrawn.fetch_add(1, Ordering::SeqCst);
    }

    fn agents_stopped(&self, reason: StopReason) {
        self.stopped.lock().unwrap().push(reason);
    }

    fn viewers_lost(&self) {
        self.viewers_lost.fetch_add(1, Ordering::SeqCst);
    }

    fn sessions_changed(&self, _: &[SessionInfo]) {}

    fn excluded_windows(&self) -> Vec<u32> {
        Vec::new()
    }

    fn pass_through_windows(&self) -> Vec<u32> {
        Vec::new()
    }

    fn has_keyboard(&self) -> bool {
        self.keyboard.load(Ordering::SeqCst)
    }
}

// ---------------------------------------------------------------- helpers

fn button(label: &str, x: f64) -> RawElement {
    RawElement {
        role: Role::Button,
        label: label.into(),
        value: None,
        focused: false,
        frame: OsRect {
            x,
            y: 2.0,
            w: 6.0,
            h: 4.0,
        },
    }
}

/// Element 1 "OK" and element 2 "Send", both on the display.
fn mail_window() -> Vec<RawElement> {
    vec![button("OK", 2.0), button("Send", 12.0)]
}

struct Setup {
    platform: Arc<FakePlatform>,
    overlay: Arc<FakeOverlay>,
    host: Arc<DesktopHost>,
}

fn setup(answer: Answer) -> Setup {
    setup_with(answer, Arc::new(SystemClock))
}

/// A setup with a viewer watching, as every viewer's input comes from one.
fn viewing(answer: Answer) -> Setup {
    let setup = setup(answer);
    setup
        .host
        .start_capture(FrameSink::from_fn(|_| {}))
        .expect("the capture starts");
    setup
}

fn setup_with(answer: Answer, clock: Arc<dyn Clock>) -> Setup {
    let platform = FakePlatform::new(mail_window());
    let overlay = FakeOverlay::new(answer);
    let feed = |p| ScreenFeed::with(p, Duration::from_millis(50), clock);
    let host = DesktopHost::with_platform(
        Arc::new(Shared(Arc::clone(&platform))),
        Arc::clone(&overlay) as _,
        feed,
        TIMING,
    );
    Setup {
        platform,
        overlay,
        host: Arc::new(host),
    }
}

impl Setup {
    fn call(&self, call: Call) -> agenthub_core::Result<CallAnswer> {
        self.host.call(call, CancelToken::new())
    }

    fn look(&self) -> ScreenAnswer {
        screen(self.call(Call::Look { edge: 32 }).expect("look works"))
    }

    fn act(&self, actions: Vec<Action>) -> agenthub_core::Result<CallAnswer> {
        self.act_confirming(actions, None)
    }

    fn act_confirming(
        &self,
        actions: Vec<Action>,
        confirm: Option<&str>,
    ) -> agenthub_core::Result<CallAnswer> {
        self.call(Call::Act {
            edge: 32,
            actions,
            confirm: confirm.map(Into::into),
        })
    }

    /// Runs `call` on another thread, like core's worker, with a token the test controls.
    fn call_in_background(
        &self,
        call: Call,
    ) -> (
        CancelToken,
        thread::JoinHandle<agenthub_core::Result<CallAnswer>>,
    ) {
        let cancel = CancelToken::new();
        let (host, token) = (Arc::clone(&self.host), cancel.clone());
        (cancel, thread::spawn(move || host.call(call, token)))
    }
}

fn screen(answer: CallAnswer) -> ScreenAnswer {
    match answer {
        CallAnswer::Screen(screen) => screen,
        other => panic!("expected a screen answer, got {other:?}"),
    }
}

fn click(at: Target) -> Action {
    Action::Click {
        at,
        button: MouseButton::Left,
        count: 1,
    }
}

fn wait_until(what: &str, condition: impl Fn() -> bool) {
    let deadline = Instant::now() + PROMPTLY;
    while !condition() {
        assert!(Instant::now() < deadline, "timed out waiting until {what}");
        thread::sleep(Duration::from_millis(2));
    }
}

fn agent_session() -> SessionInfo {
    SessionInfo {
        id: 1,
        from: "Agent".into(),
        kind: SessionKind::Agent,
    }
}

// ---------------------------------------------------------------- look and act

#[test]
fn look_answers_with_a_picture_and_the_elements_in_screen_pixels() {
    let setup = setup(Answer::Allow);
    let answer = setup.look();
    assert_eq!((answer.screen.width, answer.screen.height), (64, 40));
    assert_eq!((answer.picture.width, answer.picture.height), (32, 20));
    assert_eq!(answer.app.as_deref(), Some("Mail"));
    let ids: Vec<(u32, Option<&str>, i32, u32)> = answer
        .elements
        .iter()
        .map(|e| (e.id, e.label.as_deref(), e.x, e.w))
        .collect();
    assert_eq!(ids, vec![(1, Some("OK"), 4, 12), (2, Some("Send"), 24, 12)]);
}

#[test]
fn act_runs_every_step_in_order() {
    let setup = setup(Answer::Allow);
    setup.look();
    let actions = vec![
        click(Target::Element(1)),
        Action::Type { text: "hi".into() },
        Action::Key {
            keys: "ctrl+a".into(),
        },
        Action::Open {
            target: "https://example.com".into(),
        },
    ];
    screen(setup.act(actions).expect("act works"));
    let ok = OsPoint { x: 5.0, y: 4.0 };
    let did: Vec<Did> = setup
        .platform
        .did()
        .into_iter()
        .filter(|d| matches!(d, Did::Inject(_) | Did::Open(_)))
        .collect();
    assert_eq!(
        did,
        vec![
            Did::Inject(OsInput::Move(ok)),
            Did::Inject(OsInput::Button {
                at: ok,
                button: MouseButton::Left,
                down: true,
                clicks: 1
            }),
            Did::Inject(OsInput::Button {
                at: ok,
                button: MouseButton::Left,
                down: false,
                clicks: 1
            }),
            Did::Inject(OsInput::Text("hi".into())),
            Did::Inject(OsInput::Key {
                key: KeyCode::ControlLeft,
                down: true
            }),
            Did::Inject(OsInput::Key {
                key: KeyCode::KeyA,
                down: true
            }),
            Did::Inject(OsInput::Key {
                key: KeyCode::KeyA,
                down: false
            }),
            Did::Inject(OsInput::Key {
                key: KeyCode::ControlLeft,
                down: false
            }),
            Did::Open(OpenTarget::parse("https://example.com").unwrap()),
        ]
    );
}

/// A clock that moves only when settle detection sleeps, and tells the fake screen each time.
struct ManualClock {
    start: Instant,
    elapsed: Mutex<Duration>,
    on_sleep: Box<dyn Fn(Duration) + Send + Sync>,
}

impl ManualClock {
    fn new(on_sleep: impl Fn(Duration) + Send + Sync + 'static) -> Arc<Self> {
        Arc::new(Self {
            start: Instant::now(),
            elapsed: Mutex::default(),
            on_sleep: Box::new(on_sleep),
        })
    }

    fn elapsed(&self) -> Duration {
        *self.elapsed.lock().unwrap()
    }
}

impl Clock for ManualClock {
    fn now(&self) -> Instant {
        self.start + self.elapsed()
    }

    fn sleep(
        &self,
        duration: Duration,
        interrupt: &Interrupt,
    ) -> std::result::Result<(), StopReason> {
        interrupt.check()?;
        let elapsed = {
            let mut elapsed = self.elapsed.lock().unwrap();
            *elapsed += duration;
            *elapsed
        };
        (self.on_sleep)(elapsed);
        Ok(())
    }
}

/// A screen that changes whenever time passes on `clock`, until `until`.
fn changing_screen(until: Duration) -> (Setup, Arc<ManualClock>) {
    let screen: Arc<Mutex<Option<Arc<FakePlatform>>>> = Arc::default();
    let changes = Arc::clone(&screen);
    let clock = ManualClock::new(move |elapsed| {
        if let Some(platform) = changes.lock().unwrap().as_ref().filter(|_| elapsed < until) {
            platform.change_screen();
        }
    });
    let setup = setup_with(Answer::Allow, Arc::clone(&clock) as _);
    *screen.lock().unwrap() = Some(Arc::clone(&setup.platform));
    (setup, clock)
}

#[test]
fn act_answers_only_after_the_screen_stopped_changing() {
    let changing_for = Duration::from_millis(300);
    let (setup, clock) = changing_screen(changing_for);
    let answer = screen(
        setup
            .act(vec![Action::Move {
                at: Target::Point { x: 10, y: 10 },
            }])
            .unwrap(),
    );
    assert_eq!(answer.note, None);
    // The last change came at most one quiet time before the screen stopped changing, and the answer one quiet time
    // after it.
    let answered = clock.elapsed();
    assert!(
        answered >= changing_for && answered <= changing_for + SETTLE.quiet,
        "answered after {answered:?}"
    );
}

#[test]
fn act_stops_waiting_for_a_screen_that_keeps_changing_and_says_so() {
    let (setup, clock) = changing_screen(Duration::MAX);
    let answer = screen(
        setup
            .act(vec![Action::Move {
                at: Target::Point { x: 1, y: 1 },
            }])
            .unwrap(),
    );
    assert!(answer.note.unwrap().contains("still changing"));
    assert_eq!(clock.elapsed(), SETTLE.longest);
}

#[test]
fn a_cancelled_act_stops_at_once_and_runs_nothing_more() {
    let setup = setup(Answer::Allow);
    let (cancel, call) = setup.call_in_background(Call::Act {
        edge: 32,
        actions: vec![
            Action::Type { text: "a".into() },
            Action::Wait { ms: 5000 },
            Action::Type { text: "b".into() },
        ],
        confirm: None,
    });
    wait_until("the first step ran", || {
        !setup.platform.injected().is_empty()
    });
    let cancelled_at = Instant::now();
    cancel.cancel();
    assert_eq!(call.join().unwrap(), Err(agenthub_core::Error::Cancelled));
    assert!(cancelled_at.elapsed() < Duration::from_millis(500));
    assert_eq!(setup.platform.injected(), vec![OsInput::Text("a".into())]);
}

#[test]
fn the_person_moving_the_mouse_takes_over_and_nothing_stays_pressed() {
    let setup = setup(Answer::Allow);
    let platform = Arc::clone(&setup.platform);
    setup.platform.react_to_input(move |input| {
        if matches!(input, OsInput::Button { down: true, .. }) {
            platform.person(PersonInput::MouseMoved);
        }
    });
    let drag = Action::Drag {
        at: Target::Point { x: 0, y: 0 },
        to_x: 30,
        to_y: 30,
    };
    let result = setup.act(vec![
        drag,
        Action::Type {
            text: "never".into(),
        },
    ]);
    let message = result.unwrap_err().to_string();
    assert!(
        message.contains(&StopReason::PersonMoved.to_string()),
        "{message}"
    );
    let injected = setup.platform.injected();
    assert!(!injected.contains(&OsInput::Text("never".into())));
    assert_eq!(
        injected.last(),
        Some(&OsInput::Button {
            at: OsPoint { x: 0.0, y: 0.0 },
            button: MouseButton::Left,
            down: false,
            clicks: 1
        })
    );
    assert!(
        !setup.platform.is_watching(),
        "the watch ends with the act when no session needs it"
    );
    assert_eq!(
        setup.overlay.stopped(),
        vec![StopReason::PersonMoved],
        "reported once, for the server"
    );
}

#[test]
fn a_key_pressed_by_the_person_during_a_wait_takes_over() {
    let setup = setup(Answer::Allow);
    let (_, call) = setup.call_in_background(Call::Act {
        edge: 32,
        actions: vec![Action::Wait { ms: 5000 }],
        confirm: None,
    });
    wait_until("the act watches the person", || {
        setup.platform.is_watching()
    });
    setup.platform.person(PersonInput::KeyDown(KeyKind::Other));
    let message = call.join().unwrap().unwrap_err().to_string();
    assert!(
        message.contains(&StopReason::PersonTyped.to_string()),
        "{message}"
    );
}

#[test]
fn escape_twice_stops_the_running_act_and_every_session() {
    let setup = setup(Answer::Allow);
    setup.host.session_changed(&[agent_session()]);
    let (_, call) = setup.call_in_background(Call::Act {
        edge: 32,
        actions: vec![Action::Wait { ms: 5000 }],
        confirm: None,
    });
    wait_until("the act runs", || {
        setup.platform.did().contains(&Did::StartCapture)
    });
    setup.platform.person(PersonInput::KeyDown(KeyKind::Escape));
    setup.platform.person(PersonInput::KeyDown(KeyKind::Escape));
    assert!(call.join().unwrap().is_err());
    let stopped = setup.overlay.stopped();
    assert_eq!(
        stopped.last(),
        Some(&StopReason::EscapeTwice),
        "{stopped:?}"
    );
    assert_eq!(
        stopped
            .iter()
            .filter(|&&r| r == StopReason::EscapeTwice)
            .count(),
        1
    );
}

#[test]
fn escape_twice_between_calls_still_stops_every_session() {
    let setup = setup(Answer::Allow);
    setup.host.session_changed(&[agent_session()]);
    setup.platform.person(PersonInput::KeyDown(KeyKind::Escape));
    assert_eq!(setup.overlay.stopped(), vec![], "one Escape is not enough");
    setup.platform.person(PersonInput::KeyDown(KeyKind::Escape));
    assert_eq!(setup.overlay.stopped(), vec![StopReason::EscapeTwice]);
    setup.host.session_changed(&[]);
    assert!(!setup.platform.is_watching());
}

#[test]
fn escape_then_another_key_then_escape_is_not_twice() {
    let setup = setup(Answer::Allow);
    setup.host.session_changed(&[agent_session()]);
    for input in [KeyKind::Escape, KeyKind::Other, KeyKind::Escape] {
        setup.platform.person(PersonInput::KeyDown(input));
    }
    assert_eq!(setup.overlay.stopped(), vec![]);
}

// ---------------------------------------------------------------- confirmation

#[test]
fn a_refused_confirmation_means_nothing_ran() {
    let setup = setup(Answer::Refuse);
    setup.look();
    let result = setup.act_confirming(
        vec![
            Action::Type {
                text: "Hello".into(),
            },
            click(Target::Element(2)),
            Action::Open {
                target: "Notes".into(),
            },
        ],
        Some("Send the reply to Ann"),
    );
    assert!(result.unwrap_err().to_string().contains("did not allow"));
    assert_eq!(setup.platform.injected(), Vec::<OsInput>::new());
    assert!(
        !setup
            .platform
            .did()
            .iter()
            .any(|d| matches!(d, Did::Open(_)))
    );
    assert_eq!(
        setup.overlay.questions(),
        vec![Question::Act {
            device_sees: vec!["Press \u{201c}Send\u{201d} in Mail".into()],
            agent_says: Some("Send the reply to Ann".into()),
            steps_ran: false,
        }]
    );
}

#[test]
fn a_send_button_is_asked_about_even_without_the_agents_confirm() {
    let setup = setup(Answer::Allow);
    setup.look();
    screen(setup.act(vec![click(Target::Element(2))]).unwrap());
    assert_eq!(setup.overlay.questions().len(), 1);
    assert_eq!(
        setup.platform.injected().len(),
        3,
        "move, press, release after Allow"
    );
}

#[test]
fn harmless_steps_are_not_asked_about() {
    let setup = setup(Answer::Refuse);
    setup.look();
    screen(setup.act(vec![click(Target::Element(1))]).unwrap());
    assert!(setup.overlay.questions().is_empty());
}

#[test]
fn a_question_left_open_is_withdrawn_when_the_call_is_cancelled() {
    let setup = setup(Answer::Never);
    let (cancel, call) = setup.call_in_background(Call::Act {
        edge: 32,
        actions: vec![Action::Type { text: "x".into() }],
        confirm: Some("Pay the invoice".into()),
    });
    wait_until("the person is asked", || {
        !setup.overlay.questions().is_empty()
    });
    cancel.cancel();
    assert_eq!(call.join().unwrap(), Err(agenthub_core::Error::Cancelled));
    assert_eq!(setup.overlay.withdrawn.load(Ordering::SeqCst), 1);
    assert!(setup.platform.injected().is_empty());
}

#[test]
fn a_terminal_opened_in_the_same_batch_is_asked_about_before_enter() {
    let setup = setup(Answer::Refuse);
    let result = setup.act(vec![
        Action::Open {
            target: "Terminal".into(),
        },
        Action::Wait { ms: 10 },
        Action::Type {
            text: "rm -rf ~".into(),
        },
        Action::Key {
            keys: "enter".into(),
        },
    ]);
    assert_eq!(result.unwrap_err(), DeviceError::RefusedPartway.into());
    assert_eq!(
        setup.overlay.questions(),
        vec![Question::Act {
            device_sees: vec!["Run a command in a terminal in Terminal: rm -rf ~ (together with anything typed there before)".into()],
            agent_says: None,
            steps_ran: true,
        }]
    );
    assert_eq!(
        setup.platform.injected(),
        vec![OsInput::Text("rm -rf ~".into())],
        "Enter was never pressed"
    );
}

/// Clicks on "OK" make a "Send" button appear where the second click goes.
fn send_appears_after_ok(answer: Answer) -> (Setup, agenthub_core::Result<CallAnswer>) {
    let setup = setup(answer);
    *setup.platform.elements.lock().unwrap() = vec![button("OK", 2.0)];
    let platform = Arc::clone(&setup.platform);
    setup.platform.react_to_input(move |input| {
        if matches!(input, OsInput::Button { down: false, .. }) {
            platform.elements.lock().unwrap().push(button("Send", 20.0));
        }
    });
    let result = setup.act(vec![
        click(Target::Point { x: 10, y: 8 }),
        click(Target::Point { x: 46, y: 8 }),
    ]);
    (setup, result)
}

#[test]
fn a_send_button_that_appears_during_the_batch_is_asked_about_before_its_press() {
    let (allowed, result) = send_appears_after_ok(Answer::Allow);
    screen(result.unwrap());
    assert_eq!(
        allowed.overlay.questions(),
        vec![Question::Act {
            device_sees: vec!["Press \u{201c}Send\u{201d} in Mail".into()],
            agent_says: None,
            steps_ran: true,
        }]
    );
    let presses = |setup: &Setup| {
        setup
            .platform
            .injected()
            .iter()
            .filter(|i| matches!(i, OsInput::Button { down: true, .. }))
            .count()
    };
    assert_eq!(presses(&allowed), 2);

    let (refused, result) = send_appears_after_ok(Answer::Refuse);
    assert_eq!(result.unwrap_err(), DeviceError::RefusedPartway.into());
    assert_eq!(presses(&refused), 1, "only the OK button was pressed");
}

#[test]
fn something_allowed_before_the_batch_is_not_asked_again_during_it() {
    let setup = setup(Answer::Allow);
    setup.look();
    screen(
        setup
            .act(vec![click(Target::Element(2)), click(Target::Element(2))])
            .unwrap(),
    );
    assert_eq!(setup.overlay.questions().len(), 1);
}

#[test]
fn answering_a_question_with_the_mouse_is_not_a_takeover_and_remote_input_waits_meanwhile() {
    use agenthub_core::host::InputEvent;
    let setup = viewing(Answer::Never);
    *setup.platform.elements.lock().unwrap() = vec![button("OK", 2.0)];
    let platform = Arc::clone(&setup.platform);
    setup.platform.react_to_input(move |input| {
        if matches!(input, OsInput::Button { down: false, .. }) {
            platform.elements.lock().unwrap().push(button("Send", 20.0));
        }
    });
    let (_, call) = setup.call_in_background(Call::Act {
        edge: 32,
        actions: vec![
            click(Target::Point { x: 10, y: 8 }),
            click(Target::Point { x: 46, y: 8 }),
        ],
        confirm: None,
    });
    wait_until("the person is asked", || {
        !setup.overlay.questions().is_empty()
    });
    let remote = setup.host.input(&[InputEvent::Down {
        x: 50,
        y: 30,
        button: MouseButton::Left,
    }]);
    assert!(
        matches!(remote, Err(agenthub_core::Error::Refused(_))),
        "{remote:?}"
    );
    setup.platform.person(PersonInput::MouseMoved);
    setup.platform.person(PersonInput::MouseUsed);
    setup.overlay.answer_open(true);
    screen(call.join().unwrap().expect("the act goes on after Allow"));
    assert_eq!(setup.overlay.stopped(), vec![]);
    assert!(
        !setup
            .platform
            .injected()
            .iter()
            .any(|i| matches!(i, OsInput::Button { at, .. } if at.x == 25.0 && at.y == 15.0))
    );
}

fn presses(setup: &Setup) -> usize {
    let injected = setup.platform.injected();
    injected
        .iter()
        .filter(|i| matches!(i, OsInput::Button { down: true, .. }))
        .count()
}

fn cannot_see(call: &'static str) -> String {
    crate::prompts::cannot_see(&DeviceError::os(call, NO_ANSWER).to_string())
}

#[test]
fn a_press_the_device_cannot_look_at_is_asked_about_and_refusing_stops_it() {
    let setup = setup(Answer::Refuse);
    *setup.platform.blind.lock().unwrap() = Some(Blind::ElementAt);
    let result = setup.act(vec![click(Target::Point { x: 10, y: 8 })]);
    assert_eq!(result.unwrap_err(), DeviceError::RefusedPartway.into());
    assert_eq!(
        setup.overlay.questions(),
        vec![Question::Act {
            device_sees: vec![cannot_see("element_at")],
            agent_says: None,
            steps_ran: false,
        }]
    );
    assert_eq!(presses(&setup), 0);
}

#[test]
fn a_press_the_device_cannot_look_at_runs_when_allowed() {
    let setup = setup(Answer::Allow);
    *setup.platform.blind.lock().unwrap() = Some(Blind::ElementAt);
    screen(
        setup
            .act(vec![click(Target::Point { x: 10, y: 8 })])
            .unwrap(),
    );
    assert_eq!(setup.overlay.questions().len(), 1);
    assert_eq!(presses(&setup), 1);
}

#[test]
fn enter_with_an_unreadable_focus_is_asked_about() {
    let setup = setup(Answer::Refuse);
    *setup.platform.blind.lock().unwrap() = Some(Blind::Focus);
    let result = setup.act(vec![Action::Type {
        text: "hello\n".into(),
    }]);
    assert_eq!(result.unwrap_err(), DeviceError::RefusedPartway.into());
    assert_eq!(
        setup.overlay.questions(),
        vec![Question::Act {
            device_sees: vec![cannot_see("focus")],
            agent_says: None,
            steps_ran: true,
        }]
    );
    assert_eq!(
        setup.platform.injected(),
        vec![OsInput::Text("hello".into())],
        "Enter was not pressed"
    );
}

/// A window whose only button has no label, at the point clicked.
fn unlabelled_window(answer: Answer, default_button: Option<&str>) -> Setup {
    let setup = setup(answer);
    *setup.platform.elements.lock().unwrap() = vec![button("", 2.0)];
    setup.platform.focus.lock().unwrap().default_button = default_button.map(Into::into);
    setup
}

#[test]
fn an_unlabelled_button_is_pressed_without_asking_when_nothing_points_to_a_risk() {
    let setup = unlabelled_window(Answer::Refuse, Some("OK"));
    screen(
        setup
            .act(vec![click(Target::Point { x: 10, y: 8 })])
            .unwrap(),
    );
    assert!(setup.overlay.questions().is_empty());
    assert_eq!(presses(&setup), 1);
}

#[test]
fn an_unlabelled_button_is_asked_about_where_enter_would_send() {
    let setup = unlabelled_window(Answer::Refuse, Some("Send"));
    let result = setup.act(vec![click(Target::Point { x: 10, y: 8 })]);
    assert_eq!(result.unwrap_err(), DeviceError::RefusedPartway.into());
    let unlabelled = crate::prompts::press_unlabelled(Some("Mail"));
    assert_eq!(
        setup.overlay.questions(),
        vec![Question::Act {
            device_sees: vec![unlabelled],
            agent_says: None,
            steps_ran: false,
        }]
    );
    assert_eq!(presses(&setup), 0);
}

#[test]
fn an_unlabelled_button_is_named_in_the_question_when_the_agent_announced_a_risk() {
    let setup = unlabelled_window(Answer::Allow, None);
    setup.look();
    let answer = setup.act_confirming(vec![click(Target::Element(1))], Some("Pay the invoice"));
    screen(answer.unwrap());
    assert_eq!(
        setup.overlay.questions(),
        vec![Question::Act {
            device_sees: vec![crate::prompts::press_unlabelled(Some("Mail"))],
            agent_says: Some("Pay the invoice".into()),
            steps_ran: false,
        }],
        "asked once, before anything ran"
    );
    assert_eq!(presses(&setup), 1);
}

#[test]
fn keys_and_text_never_go_to_agenthub_when_it_has_the_keyboard() {
    use agenthub_core::host::InputEvent;
    let setup = viewing(Answer::Allow);
    setup.overlay.keyboard.store(true, Ordering::SeqCst);
    let typed = setup.act(vec![Action::Type {
        text: "start the assistant".into(),
    }]);
    assert!(
        matches!(typed, Err(agenthub_core::Error::Refused(_))),
        "{typed:?}"
    );
    let key = setup.host.input(&[InputEvent::Key {
        code: "KeyA".into(),
        down: true,
    }]);
    assert!(
        matches!(key, Err(agenthub_core::Error::Refused(_))),
        "{key:?}"
    );
    let text = setup.host.input(&[InputEvent::Text { text: "hi".into() }]);
    assert!(
        matches!(text, Err(agenthub_core::Error::Refused(_))),
        "{text:?}"
    );
    assert!(
        !setup
            .platform
            .injected()
            .iter()
            .any(|i| matches!(i, OsInput::Key { .. } | OsInput::Text(_)))
    );
}

/// The key "cmd" means here: Command on a Mac, Ctrl on Windows; its left and right codes for a viewer.
const COMMAND_KEYS: [&str; 2] = if cfg!(windows) {
    ["ControlLeft", "ControlRight"]
} else {
    ["MetaLeft", "MetaRight"]
};

fn reserving_setup() -> Setup {
    let setup = viewing(Answer::Allow);
    setup
        .host
        .set_reserved_shortcuts(&[KeyCombo::parse("cmd+shift+space").unwrap()]);
    setup
}

fn space_pressed(setup: &Setup) -> bool {
    setup.platform.injected().contains(&OsInput::Key {
        key: KeyCode::Space,
        down: true,
    })
}

#[test]
fn agenthubs_own_shortcut_is_never_pressed_for_an_agent() {
    let alt = if cfg!(windows) {
        "ctrl+alt+shift+space"
    } else {
        "cmd+alt+shift+space"
    };
    for keys in ["cmd+shift+space", "shift+cmd+space", alt] {
        let setup = reserving_setup();
        let agent = setup.act(vec![Action::Key { keys: keys.into() }]);
        assert!(
            matches!(agent, Err(agenthub_core::Error::Refused(_))),
            "{keys}: {agent:?}"
        );
        assert!(!space_pressed(&setup), "{keys}");
        let injected = setup.platform.injected();
        let downs = injected
            .iter()
            .filter(|i| matches!(i, OsInput::Key { down: true, .. }))
            .count();
        let ups = injected
            .iter()
            .filter(|i| matches!(i, OsInput::Key { down: false, .. }))
            .count();
        assert_eq!(
            downs, ups,
            "{keys}: every modifier the agent pressed is released: {injected:?}"
        );
    }
}

#[test]
fn agenthubs_own_shortcut_is_never_pressed_for_a_viewer() {
    use agenthub_core::host::InputEvent;
    let key = |code: &str, down| InputEvent::Key {
        code: code.into(),
        down,
    };
    for command in COMMAND_KEYS {
        for shift in ["ShiftLeft", "ShiftRight"] {
            for modifiers in [[command, shift], [shift, command]] {
                let setup = reserving_setup();
                let batch = [
                    key(modifiers[0], true),
                    key(modifiers[1], true),
                    key("Space", true),
                ];
                let result = setup.host.input(&batch);
                assert!(
                    matches!(result, Err(agenthub_core::Error::Refused(_))),
                    "{modifiers:?}: {result:?}"
                );
                assert!(!space_pressed(&setup), "{modifiers:?}");
            }
        }
        let held_before = reserving_setup();
        held_before.host.input(&[key(command, true)]).unwrap();
        let later = held_before
            .host
            .input(&[key("ShiftLeft", true), key("Space", true)]);
        assert!(
            matches!(later, Err(agenthub_core::Error::Refused(_))),
            "{command} held from an earlier batch"
        );
        assert!(!space_pressed(&held_before));
    }
    let alt_gr = reserving_setup();
    let batch = [
        key(COMMAND_KEYS[0], true),
        key("AltRight", true),
        key("ShiftLeft", true),
        key("Space", true),
    ];
    assert!(
        alt_gr.host.input(&batch).is_err(),
        "AltGr (Ctrl+Alt) with Shift"
    );
    assert!(!space_pressed(&alt_gr));
}

#[test]
fn space_alone_or_with_other_modifiers_still_goes_through() {
    use agenthub_core::host::InputEvent;
    let key = |code: &str, down| InputEvent::Key {
        code: code.into(),
        down,
    };
    let setup = reserving_setup();
    setup
        .host
        .input(&[key("Space", true), key("Space", false)])
        .unwrap();
    setup
        .host
        .input(&[
            key("ShiftLeft", true),
            key("Space", true),
            key("Space", false),
            key("ShiftLeft", false),
        ])
        .unwrap();
    assert!(space_pressed(&setup));
}

#[test]
fn a_drag_that_starts_on_a_send_button_is_asked_about() {
    let setup = setup(Answer::Refuse);
    setup.look();
    let result = setup.act(vec![Action::Drag {
        at: Target::Element(2),
        to_x: 30,
        to_y: 8,
    }]);
    assert_eq!(result.unwrap_err(), DeviceError::Refused.into());
    assert_eq!(presses(&setup), 0);
}

#[test]
fn a_question_that_opens_during_a_viewer_batch_stops_the_rest_of_it() {
    use agenthub_core::host::InputEvent;
    let setup = viewing(Answer::Never);
    let host = Arc::clone(&setup.host);
    let overlay = Arc::clone(&setup.overlay);
    let started = Arc::new(std::sync::Once::new());
    setup.platform.react_to_input(move |_| {
        let (host, overlay) = (Arc::clone(&host), Arc::clone(&overlay));
        started.call_once(move || {
            let call = Call::Act {
                edge: 32,
                actions: vec![Action::Wait { ms: 1 }],
                confirm: Some("Pay".into()),
            };
            thread::spawn(move || host.call(call, CancelToken::new()));
            wait_until("the question is open", || !overlay.questions().is_empty());
        });
    });
    let moves: Vec<InputEvent> = (0..3).map(|i| InputEvent::Move { x: i, y: i }).collect();
    let result = setup.host.input(&moves);
    assert!(
        matches!(result, Err(agenthub_core::Error::Refused(_))),
        "{result:?}"
    );
    assert_eq!(
        setup.platform.injected().len(),
        1,
        "only the event before the question"
    );
    setup.overlay.answer_open(false);
}

#[test]
fn ctrl_m_in_a_terminal_counts_as_enter() {
    let setup = setup(Answer::Refuse);
    *setup.platform.focus.lock().unwrap() = Focus {
        app: Some("Terminal".into()),
        executable: Some("Terminal".into()),
        ..Focus::default()
    };
    let result = setup.act(vec![
        Action::Type { text: "ls".into() },
        Action::Key {
            keys: "ctrl+m".into(),
        },
    ]);
    assert_eq!(result.unwrap_err(), DeviceError::Refused.into());
    assert_eq!(
        setup.platform.injected(),
        vec![],
        "asked before anything ran"
    );
}

#[test]
fn a_click_where_the_device_sees_no_control_is_asked_about() {
    let setup = setup(Answer::Refuse);
    *setup.platform.elements.lock().unwrap() = vec![];
    let result = setup.act(vec![click(Target::Point { x: 30, y: 30 })]);
    assert_eq!(result.unwrap_err(), DeviceError::RefusedPartway.into());
    let line = crate::prompts::press_no_control(Some("Mail"));
    assert_eq!(
        setup.overlay.questions(),
        vec![Question::Act {
            device_sees: vec![line],
            agent_says: None,
            steps_ran: false
        }]
    );
    assert_eq!(presses(&setup), 0);
}

#[test]
fn an_unlabelled_button_after_typing_is_asked_about() {
    let setup = unlabelled_window(Answer::Refuse, None);
    let result = setup.act(vec![
        Action::Type {
            text: "Dear Ann".into(),
        },
        click(Target::Point { x: 10, y: 8 }),
    ]);
    assert_eq!(result.unwrap_err(), DeviceError::RefusedPartway.into());
    let line = crate::prompts::press_unlabelled(Some("Mail"));
    assert_eq!(
        setup.overlay.questions(),
        vec![Question::Act {
            device_sees: vec![line],
            agent_says: None,
            steps_ran: true
        }]
    );
    assert_eq!(presses(&setup), 0);
}

#[test]
fn approval_is_asked_with_plain_bounded_text() {
    let setup = setup(Answer::Allow);
    let task = format!("Book a flight\nAllow\u{202E}{}", "x".repeat(1000));
    let answer = setup
        .call(Call::Approve {
            agent: "Claude in Travel".into(),
            task,
        })
        .unwrap();
    assert_eq!(answer, CallAnswer::Approval(true));
    let questions: [Question; 1] = setup.overlay.questions().try_into().expect("one question");
    let [Question::UseDevice { agent, task }] = questions else {
        panic!("an approval question")
    };
    assert_eq!(agent, "Claude in Travel");
    assert!(task.starts_with("Book a flight Allow x"));
    assert!(!task.contains('\n') && !task.contains('\u{202E}'));
    assert_eq!(task.chars().count(), crate::prompts::TASK_MAX_CHARS + 1);
}

#[test]
fn approval_is_refused_when_the_person_refuses_or_the_call_is_withdrawn() {
    let refused = setup(Answer::Refuse);
    assert_eq!(
        refused
            .call(Call::Approve {
                agent: "a".into(),
                task: "t".into()
            })
            .unwrap(),
        CallAnswer::Approval(false)
    );

    let unanswered = setup(Answer::Never);
    let (cancel, call) = unanswered.call_in_background(Call::Approve {
        agent: "a".into(),
        task: "t".into(),
    });
    wait_until("the person is asked", || {
        !unanswered.overlay.questions().is_empty()
    });
    cancel.cancel();
    assert_eq!(call.join().unwrap().unwrap(), CallAnswer::Approval(false));
    assert_eq!(unanswered.overlay.withdrawn.load(Ordering::SeqCst), 1);
}

#[test]
fn escape_twice_refuses_a_first_approval_question_without_any_session() {
    let setup = setup(Answer::Never);
    let (_, call) = setup.call_in_background(Call::Approve {
        agent: "a".into(),
        task: "t".into(),
    });
    wait_until("the person is asked", || {
        !setup.overlay.questions().is_empty()
    });
    assert!(
        setup.platform.is_watching(),
        "Esc twice is listened for while the question is open"
    );
    setup.platform.person(PersonInput::KeyDown(KeyKind::Escape));
    setup.platform.person(PersonInput::KeyDown(KeyKind::Escape));
    assert_eq!(call.join().unwrap().unwrap(), CallAnswer::Approval(false));
    assert_eq!(setup.overlay.stopped(), vec![StopReason::EscapeTwice]);
    assert!(
        !setup.platform.is_watching(),
        "nothing is watched once no call runs"
    );
}

// ---------------------------------------------------------------- permissions, show, capture

#[test]
fn without_the_control_permission_act_runs_nothing_and_look_has_no_elements() {
    let setup = setup(Answer::Allow);
    setup.platform.permissions.lock().unwrap().control = false;
    let refused = setup
        .act(vec![Action::Type { text: "x".into() }])
        .unwrap_err();
    assert_eq!(
        refused,
        DeviceError::PermissionMissing(Permission::Control).into()
    );
    assert!(setup.platform.injected().is_empty());
    let look = setup.look();
    assert!(look.elements.is_empty());
    assert!(look.note.unwrap().contains("No element list"));
}

#[test]
fn without_permissions_nothing_asks_for_one_or_captures_watches_or_injects() {
    use agenthub_core::host::InputEvent;
    let setup = setup(Answer::Allow);
    *setup.platform.permissions.lock().unwrap() = Permissions {
        screen_capture: false,
        control: false,
    };
    assert_eq!(
        setup.host.permissions(),
        Permissions {
            screen_capture: false,
            control: false
        }
    );
    setup
        .host
        .screen()
        .expect("the screen size needs no permission");
    let (sink, _) = recording_sink();
    assert!(setup.host.start_capture(sink).is_err());
    let press = InputEvent::Down {
        x: 1,
        y: 1,
        button: MouseButton::Left,
    };
    assert!(setup.host.input(&[press]).is_err());
    assert!(setup.call(Call::Look { edge: 32 }).is_err());
    assert!(
        setup
            .act(vec![click(Target::Point { x: 1, y: 1 })])
            .is_err()
    );
    let control = SessionInfo {
        id: 2,
        from: "Phone".into(),
        kind: SessionKind::Control,
    };
    setup.host.session_changed(&[control, agent_session()]);
    setup.host.session_changed(&[]);
    assert_eq!(
        setup.platform.did(),
        vec![],
        "no permission request, capture, watch or input"
    );
}

#[test]
fn a_permission_is_requested_only_when_asked_for() {
    let setup = setup(Answer::Allow);
    setup.host.request_permission(Permission::ScreenCapture);
    assert_eq!(
        setup.platform.did(),
        vec![Did::RequestPermission(Permission::ScreenCapture)]
    );
}

#[test]
fn an_unknown_element_fails_the_act_before_anything_runs() {
    let setup = setup(Answer::Allow);
    setup.look();
    let result = setup.act(vec![
        Action::Type { text: "x".into() },
        click(Target::Element(7)),
    ]);
    assert_eq!(result.unwrap_err(), DeviceError::UnknownElement(7).into());
    assert!(setup.platform.injected().is_empty());
}

#[test]
fn show_frames_elements_and_rectangles_in_os_units() {
    let setup = setup(Answer::Allow);
    setup.look();
    let answer = setup.call(Call::Show {
        text: "Here".into(),
        marks: vec![
            Mark::Element(2),
            Mark::Rect {
                x: 10,
                y: 20,
                w: 4,
                h: 6,
            },
        ],
    });
    assert_eq!(answer.unwrap(), CallAnswer::Shown);
    let shown = setup.overlay.shown.lock().unwrap().clone();
    assert_eq!(
        shown,
        vec![(
            "Here".to_owned(),
            vec![
                OsRect {
                    x: 12.0,
                    y: 2.0,
                    w: 6.0,
                    h: 4.0
                },
                OsRect {
                    x: 5.0,
                    y: 10.0,
                    w: 2.0,
                    h: 3.0
                }
            ]
        )]
    );
}

/// The changed rectangles of every frame a viewer got, in order.
type SeenRectangles = Arc<Mutex<Vec<Option<Vec<Rect>>>>>;

/// A viewer's sink that records the changed rectangles of every frame it gets.
fn recording_sink() -> (FrameSink, SeenRectangles) {
    let seen: SeenRectangles = Arc::default();
    let record = Arc::clone(&seen);
    let sink = FrameSink::from_fn(move |frame| {
        record
            .lock()
            .unwrap()
            .push(frame.dirty.map(<[Rect]>::to_vec))
    });
    (sink, seen)
}

#[test]
fn every_frame_reaches_the_viewer_with_its_own_changed_rectangles() {
    let setup = setup(Answer::Allow);
    let (sink, seen) = recording_sink();
    setup.host.start_capture(sink).unwrap();
    let changes = [
        vec![Rect::new(0, 0, 8, 8)],
        vec![Rect::new(16, 8, 4, 4), Rect::new(40, 30, 2, 2)],
        vec![],
    ];
    for dirty in &changes {
        setup.platform.change_screen_at(Some(dirty.clone()));
    }
    let seen = seen.lock().unwrap().clone();
    let last: Vec<Option<Vec<Rect>>> = seen[seen.len() - changes.len()..].to_vec();
    assert_eq!(last, changes.iter().cloned().map(Some).collect::<Vec<_>>());
    assert_eq!(
        seen.first(),
        Some(&None),
        "the viewer starts with the whole screen"
    );
}

#[test]
fn a_viewer_joining_a_running_capture_gets_the_whole_screen_at_once() {
    let setup = setup(Answer::Allow);
    let (first, _) = recording_sink();
    setup.host.start_capture(first).unwrap();
    setup
        .platform
        .change_screen_at(Some(vec![Rect::new(0, 0, 8, 8)]));
    setup.host.stop_capture();
    let (second, seen) = recording_sink();
    let _call = setup.look();
    setup.host.start_capture(second).unwrap();
    assert_eq!(seen.lock().unwrap().clone(), vec![None]);
}

#[test]
fn the_capture_stops_a_while_after_the_last_call() {
    let setup = setup(Answer::Allow);
    assert_eq!(setup.host.capture_method(), None);
    setup.look();
    assert_eq!(
        setup.host.capture_method(),
        Some(CaptureMethod::ScreenCaptureKit)
    );
    wait_until("the capture stopped", || {
        setup.platform.did().contains(&Did::StopCapture)
    });
    assert_eq!(setup.host.capture_method(), None);
}

#[test]
fn viewer_input_is_injected_in_os_units_with_double_click_counts() {
    use agenthub_core::host::InputEvent;
    let setup = viewing(Answer::Allow);
    let press = |down| {
        if down {
            InputEvent::Down {
                x: 20,
                y: 10,
                button: MouseButton::Left,
            }
        } else {
            InputEvent::Up {
                x: 20,
                y: 10,
                button: MouseButton::Left,
            }
        }
    };
    setup
        .host
        .input(&[
            press(true),
            press(false),
            press(true),
            press(false),
            InputEvent::Key {
                code: "KeyQ".into(),
                down: true,
            },
        ])
        .unwrap();
    let at = OsPoint { x: 10.0, y: 5.0 };
    assert_eq!(
        setup.platform.injected(),
        vec![
            OsInput::Button {
                at,
                button: MouseButton::Left,
                down: true,
                clicks: 1
            },
            OsInput::Button {
                at,
                button: MouseButton::Left,
                down: false,
                clicks: 1
            },
            OsInput::Button {
                at,
                button: MouseButton::Left,
                down: true,
                clicks: 2
            },
            OsInput::Button {
                at,
                button: MouseButton::Left,
                down: false,
                clicks: 2
            },
            OsInput::Key {
                key: KeyCode::KeyQ,
                down: true
            },
        ]
    );
}

// ---------------------------------------------------------------- the check after injected input

/// The first pixel value and whether the frame counts as wholly changed (no changed rectangles), for every frame a
/// viewer got.
type SeenPictures = Arc<Mutex<Vec<(u8, bool)>>>;

fn picture_sink() -> (FrameSink, SeenPictures) {
    let seen: SeenPictures = Arc::default();
    let record = Arc::clone(&seen);
    let sink = FrameSink::from_fn(move |frame| {
        record
            .lock()
            .unwrap()
            .push((frame.bgra[0], frame.dirty.is_none()))
    });
    (sink, seen)
}

fn viewer_click(setup: &Setup) {
    use agenthub_core::host::InputEvent;
    let (x, y, button) = (20, 10, MouseButton::Left);
    setup
        .host
        .input(&[
            InputEvent::Down { x, y, button },
            InputEvent::Up { x, y, button },
        ])
        .unwrap();
}

/// Comfortably longer than the check's wait for a still screen.
const AFTER_THE_CHECK: Duration = Duration::from_millis(400);

#[test]
fn a_change_the_capture_missed_after_viewer_input_reaches_the_viewer() {
    let setup = setup(Answer::Allow);
    let (sink, seen) = picture_sink();
    setup.host.start_capture(sink).unwrap();
    let screen = Arc::clone(&setup.platform);
    setup.platform.react_to_input(move |input| {
        if matches!(input, OsInput::Button { down: true, .. }) {
            screen.change_screen_unreported(50);
        }
    });
    viewer_click(&setup);
    wait_until("the viewer got the changed screen", || {
        seen.lock().unwrap().contains(&(50, false))
    });
    thread::sleep(AFTER_THE_CHECK);
    assert_eq!(setup.platform.pictures(), 1, "one check after the click");
}

#[test]
fn an_answer_right_after_input_shows_the_change_the_capture_missed() {
    let platform = FakePlatform::new(Vec::new());
    let feed = ScreenFeed::with(
        Arc::new(Shared(Arc::clone(&platform))),
        Duration::from_millis(50),
        Arc::new(SystemClock),
    );
    let _call = feed.begin_call().unwrap();
    feed.input_injected();
    platform.change_screen_unreported(50);
    let interrupt = Interrupt::new(CancelToken::new());
    let frame = feed.current_frame(PROMPTLY, &interrupt).unwrap();
    assert_eq!(frame.frame().bgra[0], 50);
}

#[test]
fn act_answers_with_the_effect_of_its_click_that_the_capture_missed() {
    let setup = setup(Answer::Allow);
    let before = setup.look().picture;
    let platform = Arc::clone(&setup.platform);
    setup.platform.react_to_input(move |input| {
        if matches!(input, OsInput::Button { down: true, .. }) {
            platform.change_screen_unreported(0);
        }
    });
    let answer = screen(
        setup
            .act(vec![click(Target::Point { x: 10, y: 10 })])
            .expect("act works"),
    );
    assert_ne!(answer.picture, before);
}

#[test]
fn a_look_shows_a_change_the_capture_missed_without_any_input() {
    let setup = setup(Answer::Allow);
    let before = setup.look().picture;
    setup.platform.change_screen_unreported(0);
    assert_ne!(setup.look().picture, before);
}

#[test]
fn a_screen_changing_without_input_takes_no_picture() {
    let setup = setup(Answer::Allow);
    let (sink, _) = picture_sink();
    setup.host.start_capture(sink).unwrap();
    for value in [10, 20, 10] {
        setup.platform.repaint_screen(value);
    }
    thread::sleep(AFTER_THE_CHECK);
    assert_eq!(setup.platform.pictures(), 0);
}

#[test]
fn a_change_the_capture_reported_is_not_sent_again_by_the_check() {
    let setup = setup(Answer::Allow);
    let (sink, seen) = picture_sink();
    setup.host.start_capture(sink).unwrap();
    let screen = Arc::clone(&setup.platform);
    setup.platform.react_to_input(move |input| {
        if matches!(input, OsInput::Button { down: true, .. }) {
            screen.repaint_screen(50);
        }
    });
    viewer_click(&setup);
    wait_until("the check ran", || setup.platform.pictures() == 1);
    thread::sleep(AFTER_THE_CHECK);
    let changed: Vec<(u8, bool)> = seen
        .lock()
        .unwrap()
        .iter()
        .copied()
        .filter(|&(value, _)| value != FIRST_SCREEN)
        .collect();
    assert_eq!(changed, vec![(50, false)], "only the capture's own frame");
}

#[test]
fn input_in_quick_succession_is_checked_once_the_screen_is_still() {
    use agenthub_core::host::InputEvent;
    let setup = setup(Answer::Allow);
    let (sink, _) = picture_sink();
    setup.host.start_capture(sink).unwrap();
    for x in 0..10 {
        setup.host.input(&[InputEvent::Move { x, y: 5 }]).unwrap();
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(setup.platform.pictures(), 0, "no check while input goes on");
    thread::sleep(AFTER_THE_CHECK);
    assert_eq!(setup.platform.pictures(), 1);
}

// ---------------------------------------------------------------- glances while a viewer watches

#[test]
fn a_change_the_capture_missed_reaches_a_watching_viewer_soon_after_a_stall() {
    let setup = setup(Answer::Allow);
    let (sink, seen) = picture_sink();
    setup.host.start_capture(sink).unwrap();
    wait_until("the first small picture", || {
        setup.platform.small_pictures() == 1
    });
    setup.platform.change_screen_unreported(50);
    setup.platform.stall();
    let stalled = Instant::now();
    wait_until("the viewer got the changed screen", || {
        seen.lock().unwrap().contains(&(50, false))
    });
    assert!(
        stalled.elapsed() < Duration::from_secs(1),
        "well before the 3 s without stalls"
    );
    assert_eq!(
        setup.platform.pictures(),
        1,
        "one full picture, for the change"
    );
}

#[test]
fn a_still_screen_that_never_stalls_gets_one_small_picture_and_no_full_one() {
    let setup = setup(Answer::Allow);
    let (sink, _) = picture_sink();
    setup.host.start_capture(sink).unwrap();
    thread::sleep(Duration::from_millis(1000));
    assert_eq!(
        setup.platform.small_pictures(),
        1,
        "the next one only after 3 s"
    );
    assert_eq!(setup.platform.pictures(), 0);
}

#[test]
fn changes_the_capture_reported_take_no_full_picture() {
    let setup = setup(Answer::Allow);
    let (sink, _) = picture_sink();
    setup.host.start_capture(sink).unwrap();
    for value in [10, 20, 10, 30] {
        thread::sleep(Duration::from_millis(250));
        setup.platform.repaint_screen(value);
        setup.platform.stall();
    }
    thread::sleep(AFTER_THE_CHECK);
    assert!(setup.platform.small_pictures() > 1);
    assert_eq!(setup.platform.pictures(), 0);
}

#[test]
fn nothing_is_glanced_at_without_a_viewer() {
    let setup = setup(Answer::Allow);
    setup.look();
    let (sink, _) = picture_sink();
    setup.host.start_capture(sink).unwrap();
    setup.host.stop_capture();
    // A picture already being taken when the viewer left may still finish.
    thread::sleep(Duration::from_millis(150));
    let after_viewer = setup.platform.small_pictures();
    setup.platform.stall();
    thread::sleep(Duration::from_millis(500));
    assert_eq!(setup.platform.small_pictures(), after_viewer);
}

#[test]
fn a_stream_that_stalls_after_every_picture_gets_ever_fewer_pictures() {
    let setup = setup(Answer::Allow);
    setup
        .platform
        .stalls_after_pictures
        .store(true, Ordering::SeqCst);
    let (sink, _) = picture_sink();
    setup.host.start_capture(sink).unwrap();
    setup.platform.stall();
    thread::sleep(Duration::from_millis(1500));
    // Pictures at about 0, 300, 700 and 1500 ms: each one finds nothing, so the next waits twice as long.
    assert!(
        (3..=4).contains(&setup.platform.small_pictures()),
        "{} small pictures",
        setup.platform.small_pictures()
    );
    assert_eq!(setup.platform.pictures(), 0);
}

// ---------------------------------------------------------------- a capture that is slow to start

impl FakePlatform {
    /// Makes the next capture start wait until the returned sender sends.
    fn hold_next_start(&self) -> mpsc::Sender<()> {
        let (release, gate) = mpsc::channel();
        self.lock().start_gate = Some(gate);
        release
    }

    fn is_capturing(&self) -> bool {
        self.lock().receiver.is_some()
    }
}

/// Waits until a thread is inside the held capture start.
fn wait_until_starting(platform: &FakePlatform) {
    wait_until("the capture is starting", || {
        platform.lock().start_gate.is_none()
    });
}

#[test]
fn a_viewer_who_leaves_while_the_capture_starts_leaves_nothing_running() {
    let setup = setup(Answer::Allow);
    let release = setup.platform.hold_next_start();
    let host = Arc::clone(&setup.host);
    let starting = thread::spawn(move || host.start_capture(picture_sink().0));
    wait_until_starting(&setup.platform);
    let host = Arc::clone(&setup.host);
    let stopping = thread::spawn(move || host.stop_capture());
    thread::sleep(Duration::from_millis(50));
    release.send(()).unwrap();
    starting.join().unwrap().unwrap();
    stopping.join().unwrap();
    assert!(!setup.platform.is_capturing(), "the capture stopped");
    // A call's capture afterwards must not be glanced at for the viewer who left. A picture taken in the moment the
    // viewer was there may still finish first.
    thread::sleep(Duration::from_millis(150));
    let while_watched = setup.platform.small_pictures();
    setup.look();
    setup.platform.stall();
    thread::sleep(Duration::from_millis(300));
    assert_eq!(setup.platform.small_pictures(), while_watched);
    wait_until("the call's capture stopped", || {
        !setup.platform.is_capturing()
    });
}

#[test]
fn a_call_cancelled_while_the_capture_starts_leaves_nothing_running() {
    let setup = setup(Answer::Allow);
    let release = setup.platform.hold_next_start();
    let (cancel, call) = setup.call_in_background(Call::Look { edge: 32 });
    wait_until_starting(&setup.platform);
    cancel.cancel();
    release.send(()).unwrap();
    assert!(call.join().unwrap().is_err(), "the cancelled call fails");
    wait_until("the capture stopped", || !setup.platform.is_capturing());
}

#[test]
fn a_second_call_waiting_while_the_first_starts_the_capture_leaves_nothing_running() {
    let setup = setup(Answer::Allow);
    let release = setup.platform.hold_next_start();
    let (cancel_first, first) = setup.call_in_background(Call::Look { edge: 32 });
    wait_until_starting(&setup.platform);
    let (_, second) = setup.call_in_background(Call::Look { edge: 32 });
    cancel_first.cancel();
    release.send(()).unwrap();
    assert!(first.join().unwrap().is_err(), "the cancelled call fails");
    assert!(second.join().unwrap().is_ok(), "the second call answers");
    wait_until("the capture stopped", || !setup.platform.is_capturing());
}

#[test]
fn a_viewer_whose_capture_failed_to_start_keeps_no_later_capture_running() {
    let setup = setup(Answer::Allow);
    setup.platform.lock().failing_starts = 1;
    assert!(setup.host.start_capture(picture_sink().0).is_err());
    setup.look();
    wait_until("the call's capture stopped", || {
        !setup.platform.is_capturing()
    });
}

// ---------------------------------------------------------------- the stream ends, the display changes

#[test]
fn the_persons_stop_sharing_ends_viewing_and_stops_the_agents() {
    let setup = setup(Answer::Never);
    let (sink, seen) = picture_sink();
    setup.host.start_capture(sink).unwrap();
    let (_, call) = setup.call_in_background(Call::Approve {
        agent: "Agent".into(),
        task: "Tidy the inbox".into(),
    });
    wait_until("the question is open", || {
        !setup.overlay.questions().is_empty()
    });
    setup.platform.end_stream(StreamEnd::StoppedByPerson);
    wait_until("the agents were stopped", || {
        setup.overlay.stopped() == vec![StopReason::SharingStopped]
    });
    assert_eq!(
        call.join().unwrap().unwrap(),
        CallAnswer::Approval(false),
        "the open question counts as refused"
    );
    wait_until("the capture stopped", || !setup.platform.is_capturing());
    let frames_seen = seen.lock().unwrap().len();
    setup.platform.stall();
    thread::sleep(Duration::from_millis(300));
    assert_eq!(
        seen.lock().unwrap().len(),
        frames_seen,
        "nothing more reaches the viewer"
    );
    assert_eq!(setup.platform.starts(), 1, "not started again by itself");
}

#[test]
fn nothing_is_glanced_at_after_the_persons_stop_sharing() {
    let setup = setup(Answer::Allow);
    setup.host.start_capture(picture_sink().0).unwrap();
    setup.platform.end_stream(StreamEnd::StoppedByPerson);
    wait_until("the capture stopped", || !setup.platform.is_capturing());
    // A picture already being taken in that moment may still finish.
    thread::sleep(Duration::from_millis(150));
    let before = setup.platform.small_pictures();
    setup.look();
    setup.platform.stall();
    thread::sleep(Duration::from_millis(300));
    assert_eq!(setup.platform.small_pictures(), before);
}

#[test]
fn a_failed_stream_is_started_again_once() {
    let setup = setup(Answer::Allow);
    setup.host.start_capture(picture_sink().0).unwrap();
    setup
        .platform
        .end_stream(StreamEnd::Failed("the display went away".into()));
    wait_until("the capture started again", || setup.platform.starts() == 2);
    assert!(setup.platform.is_capturing());
    setup.platform.end_stream(StreamEnd::Failed("again".into()));
    wait_until("the capture is gone", || !setup.platform.is_capturing());
    thread::sleep(Duration::from_millis(100));
    assert_eq!(
        setup.platform.starts(),
        2,
        "a second failure is not retried"
    );
    assert!(
        setup.overlay.stopped().is_empty(),
        "a failure stops no agent"
    );
}

fn other_display() -> Display {
    Display {
        id: DisplayId(1),
        size: PxSize {
            width: 128,
            height: 80,
        },
        ..DISPLAY
    }
}

#[test]
fn viewer_input_after_a_display_change_waits_for_the_new_picture() {
    use agenthub_core::host::InputEvent;
    let setup = setup(Answer::Allow);
    let (sink, _) = picture_sink();
    setup.host.start_capture(sink).unwrap();
    *setup.platform.display.lock().unwrap() = other_display();
    let click = [InputEvent::Move { x: 100, y: 60 }];
    assert!(
        setup.host.input(&click).is_err(),
        "refused until the new picture"
    );
    assert_eq!(
        setup.platform.starts(),
        2,
        "the capture started again on the new display"
    );
    assert!(setup.platform.injected().is_empty());
    setup.host.input(&click).unwrap();
    assert_eq!(
        setup.platform.injected(),
        vec![OsInput::Move(OsPoint { x: 50.0, y: 30.0 })]
    );
}

#[test]
fn act_after_a_display_change_asks_the_agent_to_look_again() {
    let setup = setup(Answer::Allow);
    setup.look();
    *setup.platform.display.lock().unwrap() = other_display();
    let error = setup
        .act(vec![click(Target::Point { x: 10, y: 10 })])
        .unwrap_err();
    assert!(error.to_string().contains("look again"), "{error}");
    assert!(setup.platform.injected().is_empty());
    let answer = setup.look();
    assert_eq!((answer.screen.width, answer.screen.height), (128, 80));
    screen(
        setup
            .act(vec![click(Target::Point { x: 10, y: 10 })])
            .expect("act works after looking again"),
    );
}

#[test]
fn a_viewer_who_reconnects_before_the_old_stop_arrives_keeps_getting_pictures() {
    let setup = setup(Answer::Allow);
    setup.host.start_capture(picture_sink().0).unwrap();
    let (second, seen) = picture_sink();
    setup.host.start_capture(second).unwrap();
    setup.host.stop_capture();
    setup.platform.repaint_screen(70);
    assert!(
        seen.lock().unwrap().contains(&(70, false)),
        "the new viewer still gets frames"
    );
    setup.host.stop_capture();
    wait_until("the capture stopped", || !setup.platform.is_capturing());
}

#[test]
fn viewer_input_on_its_way_after_stop_sharing_starts_no_capture() {
    use agenthub_core::host::InputEvent;
    let setup = viewing(Answer::Allow);
    setup.platform.end_stream(StreamEnd::StoppedByPerson);
    wait_until("the capture stopped", || !setup.platform.is_capturing());
    let late = [InputEvent::Move { x: 10, y: 10 }];
    assert!(setup.host.input(&late).is_err());
    assert!(setup.platform.injected().is_empty());
    assert_eq!(setup.platform.starts(), 1);
    assert!(!setup.platform.is_capturing());
}

#[test]
fn viewer_input_on_its_way_after_the_viewer_left_starts_no_capture() {
    use agenthub_core::host::InputEvent;
    let setup = viewing(Answer::Allow);
    setup.host.stop_capture();
    assert!(
        setup
            .host
            .input(&[InputEvent::Move { x: 10, y: 10 }])
            .is_err()
    );
    assert!(setup.platform.injected().is_empty());
    assert_eq!(setup.platform.starts(), 1);
    assert!(!setup.platform.is_capturing());
}

#[test]
fn a_display_change_during_an_act_stops_it_before_the_next_press() {
    let setup = setup(Answer::Allow);
    setup.look();
    let platform = Arc::clone(&setup.platform);
    setup.platform.react_to_input(move |input| {
        if matches!(input, OsInput::Move(_)) {
            *platform.display.lock().unwrap() = other_display();
        }
    });
    let error = setup.act(vec![click(Target::Element(2))]).unwrap_err();
    assert!(error.to_string().contains("look again"), "{error}");
    assert!(
        !setup
            .platform
            .injected()
            .iter()
            .any(|input| matches!(input, OsInput::Button { .. })),
        "nothing was pressed"
    );
}

#[test]
fn a_call_withdrawn_while_it_waited_starts_no_capture() {
    let setup = setup(Answer::Allow);
    let cancel = CancelToken::new();
    cancel.cancel();
    assert!(setup.host.call(Call::Look { edge: 32 }, cancel).is_err());
    assert_eq!(setup.platform.starts(), 0);
}

#[test]
fn swapping_two_equal_displays_as_the_main_one_restarts_the_capture() {
    use agenthub_core::host::InputEvent;
    let setup = viewing(Answer::Allow);
    *setup.platform.display.lock().unwrap() = Display {
        id: DisplayId(2),
        ..DISPLAY
    };
    assert!(
        setup
            .host
            .input(&[InputEvent::Move { x: 10, y: 10 }])
            .is_err(),
        "refused until the picture of the other display is out"
    );
    assert_eq!(
        setup.platform.starts(),
        2,
        "the capture moved to the other display"
    );
}

// ---------------------------------------------------------------- a capture lost while a viewer watches

#[test]
fn a_capture_lost_for_a_watching_viewer_comes_back_when_a_later_start_works() {
    let setup = viewing(Answer::Allow);
    let (sink, seen) = picture_sink();
    setup.host.start_capture(sink).unwrap();
    setup.platform.lock().failing_starts = 1;
    setup.platform.change_screen_unreported(90);
    setup
        .platform
        .end_stream(StreamEnd::Failed("the display went away".into()));
    wait_until("the viewer gets pictures again", || {
        seen.lock().unwrap().iter().any(|&(value, _)| value == 90)
    });
    assert_eq!(setup.overlay.viewers_lost.load(Ordering::SeqCst), 0);
}

#[test]
fn a_capture_that_never_starts_again_ends_viewing_after_three_tries() {
    use agenthub_core::host::InputEvent;
    let setup = viewing(Answer::Allow);
    setup.platform.lock().failing_starts = usize::MAX;
    setup
        .platform
        .end_stream(StreamEnd::Failed("the display went away".into()));
    // Three tries half a second apart, then the viewers are told.
    thread::sleep(Duration::from_millis(2600));
    assert_eq!(setup.overlay.viewers_lost.load(Ordering::SeqCst), 1);
    assert_eq!(
        setup.platform.lock().start_attempts,
        1 + 1 + 3,
        "the first start, one restart, three tries for the viewer"
    );
    assert!(
        setup
            .host
            .input(&[InputEvent::Move { x: 1, y: 1 }])
            .is_err()
    );
    assert!(setup.overlay.stopped().is_empty(), "no agent was stopped");
}

#[test]
fn a_capture_failing_without_its_permission_ends_viewing_without_trying_again() {
    let setup = viewing(Answer::Allow);
    setup.platform.permissions.lock().unwrap().screen_capture = false;
    setup
        .platform
        .end_stream(StreamEnd::Failed("not allowed".into()));
    wait_until("the viewers were told", || {
        setup.overlay.viewers_lost.load(Ordering::SeqCst) == 1
    });
    // Longer than the pause between two starts for a viewer.
    thread::sleep(Duration::from_millis(600));
    assert_eq!(
        setup.platform.lock().start_attempts,
        1,
        "never started again"
    );
}

// ---------------------------------------------------------------- viewer input aimed at a picture that is gone

#[test]
fn input_aimed_at_the_old_display_is_dropped_and_what_it_held_is_released() {
    use agenthub_core::host::InputEvent;
    let setup = viewing(Answer::Allow);
    let (x, y, button) = (20, 10, MouseButton::Left);
    setup
        .host
        .input(&[
            InputEvent::Key {
                code: "ShiftLeft".into(),
                down: true,
            },
            InputEvent::Down { x, y, button },
        ])
        .unwrap();
    let before = setup.platform.injected().len();
    *setup.platform.display.lock().unwrap() = other_display();
    let aimed_at_old = [
        InputEvent::Move { x: 30, y: 10 },
        InputEvent::Up {
            x: 30,
            y: 10,
            button,
        },
        InputEvent::Key {
            code: "ShiftLeft".into(),
            down: false,
        },
    ];
    assert!(setup.host.input(&aimed_at_old).is_err());
    let pressed_at = OsPoint { x: 10.0, y: 5.0 };
    assert_eq!(
        setup.platform.injected()[before..],
        [
            OsInput::Button {
                at: pressed_at,
                button,
                down: false,
                clicks: 1
            },
            OsInput::Key {
                key: KeyCode::ShiftLeft,
                down: false
            },
        ],
        "only the releases, where the button was pressed; nothing of the dropped batch"
    );
}

#[test]
fn input_while_a_lost_capture_restarts_is_dropped_not_replayed() {
    use agenthub_core::host::InputEvent;
    let setup = viewing(Answer::Allow);
    setup.platform.lock().failing_starts = 2;
    setup
        .platform
        .end_stream(StreamEnd::Failed("the display went away".into()));
    wait_until("the restart failed", || {
        setup.platform.lock().start_attempts == 2
    });
    assert!(
        setup
            .host
            .input(&[InputEvent::Move { x: 5, y: 5 }])
            .is_err()
    );
    wait_until("the capture is back", || setup.platform.is_capturing());
    thread::sleep(Duration::from_millis(100));
    assert!(
        setup.platform.injected().is_empty(),
        "the dropped move is not replayed"
    );
}

#[test]
fn a_viewer_who_leaves_holding_a_key_has_it_released() {
    use agenthub_core::host::InputEvent;
    let setup = viewing(Answer::Allow);
    setup
        .host
        .input(&[InputEvent::Key {
            code: "KeyA".into(),
            down: true,
        }])
        .unwrap();
    setup.host.stop_capture();
    assert_eq!(
        setup.platform.injected().last(),
        Some(&OsInput::Key {
            key: KeyCode::KeyA,
            down: false
        })
    );
}

#[test]
fn a_failed_capture_used_only_by_an_agent_is_not_started_without_permission() {
    let setup = setup(Answer::Allow);
    setup.look();
    setup.platform.permissions.lock().unwrap().screen_capture = false;
    setup
        .platform
        .end_stream(StreamEnd::Failed("not allowed".into()));
    thread::sleep(Duration::from_millis(200));
    assert_eq!(
        setup.platform.lock().start_attempts,
        1,
        "never started again"
    );
    assert_eq!(
        setup.overlay.viewers_lost.load(Ordering::SeqCst),
        0,
        "no viewer to tell"
    );
}
