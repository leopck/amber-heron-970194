//! Tests against the real desktop: they capture the screen, move the pointer, type and read UI Automation, all in a test
//! window this file opens. They are ignored by default and run only on a disposable Windows machine (the CI runner):
//!
//!   AGENTHUB_DEVICE_LIVE_TESTS=disposable-runner cargo test -p agenthub-device --lib windows::live_tests -- --ignored --test-threads=1
//!
//! One at a time, because they share the one pointer, keyboard focus and screen. Without that environment variable they
//! refuse to start, so `--ignored` alone on someone's own PC does not take over their mouse and keyboard.
//!
//! The test window runs in a second process (this test binary started again for `serve_test_window`), because input
//! never goes into windows of the process that injects it.

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MOVE,
    MOUSEINPUT, SendInput,
};
use windows::Win32::UI::WindowsAndMessaging::{
    BS_AUTOCHECKBOX, CallNextHookEx, CreateWindowExW, DefWindowProcW, DestroyWindow,
    DispatchMessageW, ES_AUTOHSCROLL, ES_PASSWORD, GetMessageW, GetWindowRect,
    GetWindowThreadProcessId, HC_ACTION, LLMHF_INJECTED, MSG, MSLLHOOKSTRUCT, PostThreadMessageW,
    RegisterClassW, SW_SHOW, SendMessageW, SetForegroundWindow, SetWindowsHookExW, ShowWindow,
    TranslateMessage, UnhookWindowsHookEx, WH_MOUSE_LL, WINDOW_EX_STYLE, WINDOW_STYLE, WM_GETTEXT,
    WM_QUIT, WM_SETTEXT, WNDCLASSW, WS_BORDER, WS_CHILD, WS_EX_TOPMOST, WS_OVERLAPPEDWINDOW,
    WS_VISIBLE, WindowFromPoint,
};
use windows::core::{HSTRING, PCWSTR, w};

use super::capture::Capture;
use super::display::{PhysicalPixels, pixel_rect, primary_monitor, virtual_desktop};
use super::geometry::PixelRect;
use super::hooks::HookWatch;
use super::input::{InjectError, inject};
use super::input_target::InputRefusal;
use super::takeover::INJECTED_MARK;
use super::uia::Automation;
use crate::elements::Role;
use crate::geometry::{OsPoint, OsRect};
use crate::keys::KeyCode;
use crate::platform::{MouseButton, OsInput, PersonInput};

const SETTLE: Duration = Duration::from_secs(3);
const LIVE_TESTS_VARIABLE: &str = "AGENTHUB_DEVICE_LIVE_TESTS";
const DISPOSABLE_RUNNER: &str = "disposable-runner";

/// Stops the test unless the machine was declared disposable: these tests move the pointer, type and capture the screen.
fn require_disposable_machine() {
    let value = std::env::var(LIVE_TESTS_VARIABLE).unwrap_or_default();
    assert_eq!(
        value, DISPOSABLE_RUNNER,
        "these tests take over the mouse, keyboard and screen; run them only on a disposable machine with {LIVE_TESTS_VARIABLE}={DISPOSABLE_RUNNER}"
    );
}
const TITLE: &str = "AgentHub device test";
const SECRET: &str = "hunter2";

/// What the running test is doing, for the message when it runs out of time.
static STEP: Mutex<&str> = Mutex::new("starting");

fn step(what: &'static str) {
    *STEP.lock().unwrap_or_else(PoisonError::into_inner) = what;
}

/// Ends the whole test process with a message naming the test and its step when the test is not done within its limit,
/// so a hang shows where it is instead of stalling the CI job. Dropped at the end of the test.
struct TimeLimit {
    done: Option<mpsc::Sender<()>>,
}

impl TimeLimit {
    fn new(test: &'static str, limit: Duration) -> Self {
        step("starting");
        let (done, finished) = mpsc::channel::<()>();
        std::thread::spawn(move || {
            if let Err(mpsc::RecvTimeoutError::Timeout) = finished.recv_timeout(limit) {
                let at = *STEP.lock().unwrap_or_else(PoisonError::into_inner);
                eprintln!("live test {test} did not finish within {limit:?}; it was {at}");
                std::process::exit(124);
            }
        });
        Self { done: Some(done) }
    }
}

impl Drop for TimeLimit {
    fn drop(&mut self) {
        // Dropping the sender ends the watchdog's wait before the limit.
        self.done.take();
    }
}

/// The limit for one live test: generous next to what each needs (a few seconds), short next to a CI step.
const TEST_LIMIT: Duration = Duration::from_secs(60);
/// How long the window process may take to show its window and report its controls.
const WINDOW_START_LIMIT: Duration = Duration::from_secs(20);

/// Polls `check` until it holds or `SETTLE` passed; input and drawing reach other threads asynchronously.
fn eventually(mut check: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + SETTLE;
    while Instant::now() < deadline {
        if check() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    check()
}

unsafe extern "system" fn window_procedure(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: forwarding the message unchanged to the default procedure.
    unsafe { DefWindowProcW(window, message, wparam, lparam) }
}

/// The controls of the test window, as raw window handles that may cross threads.
#[derive(Clone, Copy)]
struct Controls {
    field: isize,
    password: isize,
    send: isize,
    /// Toggled for latency samples: it has no blinking caret that would change the screen by itself.
    check: isize,
    /// Changed directly (not through input) for latency samples.
    label: isize,
}

/// A top-level window with a text field, a password field, a "Send" button, a check box and a label, run by a second
/// process.
struct TestWindow {
    server: Child,
    controls: Controls,
}

impl std::ops::Deref for TestWindow {
    type Target = Controls;

    fn deref(&self) -> &Controls {
        &self.controls
    }
}

fn hwnd(raw: isize) -> HWND {
    HWND(raw as *mut _)
}

fn child(parent: HWND, class: PCWSTR, text: &str, style: i32, (x, y): (i32, i32)) -> isize {
    // SAFETY: creates a standard control in a window of this thread.
    unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class,
            &HSTRING::from(text),
            WS_CHILD | WS_VISIBLE | WS_BORDER | WINDOW_STYLE(style as u32),
            x,
            y,
            150,
            30,
            Some(parent),
            None,
            None,
            None,
        )
        .expect("a control is created")
        .0 as isize
    }
}

/// Opens the test window on this thread, hands its controls to `announce`, then pumps its messages until WM_QUIT.
fn run_window(announce: impl FnOnce(Controls)) {
    // SAFETY: registers a class and creates windows owned by this thread, then pumps their messages until WM_QUIT.
    unsafe {
        let instance = GetModuleHandleW(PCWSTR::null()).expect("module handle");
        let class = WNDCLASSW {
            lpfnWndProc: Some(window_procedure),
            hInstance: instance.into(),
            lpszClassName: w!("AgentHubDeviceTest"),
            ..Default::default()
        };
        RegisterClassW(&class);
        let window = CreateWindowExW(
            WS_EX_TOPMOST,
            w!("AgentHubDeviceTest"),
            &HSTRING::from(TITLE),
            WS_OVERLAPPEDWINDOW | WS_VISIBLE,
            100,
            100,
            600,
            220,
            None,
            None,
            Some(instance.into()),
            None,
        )
        .expect("the test window is created");
        let controls = Controls {
            field: child(window, w!("EDIT"), "", ES_AUTOHSCROLL, (10, 20)),
            password: child(
                window,
                w!("EDIT"),
                SECRET,
                ES_PASSWORD | ES_AUTOHSCROLL,
                (170, 20),
            ),
            send: child(window, w!("BUTTON"), "Send", 0, (330, 20)),
            check: child(window, w!("BUTTON"), "Checked", BS_AUTOCHECKBOX, (10, 80)),
            label: child(window, w!("STATIC"), "0", 0, (170, 80)),
        };
        let _ = ShowWindow(window, SW_SHOW);
        let _ = SetForegroundWindow(window);
        announce(controls);
        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
        let _ = DestroyWindow(window);
    }
}

/// Set for the second process that only serves the test window.
const SERVER_VARIABLE: &str = "AGENTHUB_DEVICE_TEST_WINDOW_SERVER";
/// The line the window process prints, followed by the five control handles.
const CONTROLS_LINE: &str = "test-window-controls";

/// Not a test of its own: the body of the window process that `TestWindow::open` starts. It does nothing in a normal run.
#[test]
#[ignore = "needs a Windows desktop; see the module documentation"]
fn serve_test_window() {
    if std::env::var_os(SERVER_VARIABLE).is_none() {
        return;
    }
    // The test that started this process kills it when done; if that test itself was ended, this process goes too.
    std::thread::spawn(|| {
        std::thread::sleep(3 * TEST_LIMIT);
        std::process::exit(0);
    });
    run_window(|c| {
        println!(
            "{CONTROLS_LINE} {} {} {} {} {}",
            c.field, c.password, c.send, c.check, c.label
        );
    });
}

/// The controls from the window process's report. The report may follow the test harness's own "test … ... " on the
/// same line, because the harness ends that line only when the test ends.
fn parse_controls(line: &str) -> Option<Controls> {
    let (_, report) = line.split_once(CONTROLS_LINE)?;
    let mut numbers = report.split_whitespace().map(str::parse::<isize>);
    let mut next = || numbers.next()?.ok();
    Some(Controls {
        field: next()?,
        password: next()?,
        send: next()?,
        check: next()?,
        label: next()?,
    })
}

#[test]
fn the_window_report_is_read_even_after_the_harness_line_start() {
    let line = format!("test windows::live_tests::serve_test_window ... {CONTROLS_LINE} 1 2 3 4 5");
    let controls = parse_controls(&line).expect("the report is found");
    assert_eq!(
        (
            controls.field,
            controls.password,
            controls.send,
            controls.check,
            controls.label
        ),
        (1, 2, 3, 4, 5)
    );
    assert!(parse_controls("running 1 test").is_none());
    assert!(parse_controls(&format!("{CONTROLS_LINE} 1 2 x")).is_none());
}

impl TestWindow {
    fn open() -> Self {
        require_disposable_machine();
        step("starting the window process");
        let mut server = Command::new(std::env::current_exe().expect("this test binary"))
            .args([
                "windows::live_tests::serve_test_window",
                "--exact",
                "--ignored",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(SERVER_VARIABLE, "1")
            .stdout(Stdio::piped())
            .spawn()
            .expect("the window process starts");
        step("waiting for the window process to report its controls");
        let output = BufReader::new(server.stdout.take().expect("piped output"));
        let (found_tx, found) = mpsc::sync_channel(1);
        // Read on a thread of its own: a window process that never reports must not block the test past its limit.
        std::thread::spawn(move || {
            for line in output.lines().map_while(Result::ok) {
                println!("window process: {line}");
                if let Some(controls) = parse_controls(&line) {
                    let _ = found_tx.send(controls);
                }
            }
        });
        let controls = found
            .recv_timeout(WINDOW_START_LIMIT)
            .expect("the window process reports its controls");
        let test_window = Self { server, controls };
        step("clicking the test window to bring it to the front");
        // Clicking the window makes it the foreground window even when its process was not allowed to take focus.
        test_window.click(test_window.field);
        step("running the test's own steps");
        test_window
    }

    fn rect(&self, control: isize) -> PixelRect {
        let mut rect = RECT::default();
        // SAFETY: `rect` is a valid out-parameter; the caller holds a PhysicalPixels scope.
        unsafe { GetWindowRect(hwnd(control), &mut rect).expect("the control has a rectangle") };
        pixel_rect(rect)
    }

    fn centre(&self, control: isize) -> OsPoint {
        let rect = self.rect(control);
        OsPoint {
            x: f64::from(rect.left + rect.width() / 2),
            y: f64::from(rect.top + rect.height() / 2),
        }
    }

    fn click(&self, control: isize) {
        let _pixels = PhysicalPixels::enter();
        let at = self.centre(control);
        let press = |down| OsInput::Button {
            at,
            button: MouseButton::Left,
            down,
            clicks: 1,
        };
        inject(&[OsInput::Move(at), press(true), press(false)]).expect("the click is injected");
    }

    /// The text of a control in the window process; WM_GETTEXT, because GetWindowText reads no other process's controls.
    fn text(&self, control: isize) -> String {
        let mut buffer = [0u16; 256];
        // SAFETY: Windows copies at most `buffer.len()` units into the buffer for a standard control.
        let len = unsafe {
            SendMessageW(
                hwnd(control),
                WM_GETTEXT,
                Some(WPARAM(buffer.len())),
                Some(LPARAM(buffer.as_mut_ptr() as isize)),
            )
        };
        String::from_utf16_lossy(&buffer[..len.0.clamp(0, buffer.len() as isize) as usize])
    }

    /// Sets a control's text in the window process, the way its own program would.
    fn set_text(&self, control: isize, text: &str) {
        let text = HSTRING::from(text);
        // SAFETY: Windows copies the NUL-terminated string across to the control's process during the call.
        unsafe {
            SendMessageW(
                hwnd(control),
                WM_SETTEXT,
                None,
                Some(LPARAM(text.as_ptr() as isize)),
            )
        };
    }
}

impl Drop for TestWindow {
    fn drop(&mut self) {
        // The window process waits for nothing but its end; it may already be gone if a test closed it.
        let _ = self.server.kill();
        let _ = self.server.wait();
    }
}

#[test]
#[ignore = "needs a Windows desktop; see the module documentation"]
fn input_into_a_window_of_this_process_is_refused() {
    let _limit = TimeLimit::new("input_into_a_window_of_this_process_is_refused", TEST_LIMIT);
    require_disposable_machine();
    let (opened_tx, opened_rx) = mpsc::sync_channel(1);
    let thread = std::thread::spawn(move || {
        // SAFETY: plain query.
        let thread_id = unsafe { GetCurrentThreadId() };
        run_window(|controls| {
            opened_tx
                .send((thread_id, controls))
                .expect("the test waits")
        });
    });
    let (thread_id, controls) = opened_rx
        .recv()
        .expect("the window thread reports its window");
    let _pixels = PhysicalPixels::enter();
    let rect = {
        let mut rect = RECT::default();
        // SAFETY: `rect` is a valid out-parameter.
        unsafe { GetWindowRect(hwnd(controls.send), &mut rect) }
            .expect("the button has a rectangle");
        pixel_rect(rect)
    };
    let at = OsPoint {
        x: f64::from(rect.left + rect.width() / 2),
        y: f64::from(rect.top + rect.height() / 2),
    };
    let press = [
        OsInput::Move(at),
        OsInput::Button {
            at,
            button: MouseButton::Left,
            down: true,
            clicks: 1,
        },
    ];
    let refused = inject(&press);
    // SAFETY: posting to the window thread started above.
    unsafe { PostThreadMessageW(thread_id, WM_QUIT, WPARAM(0), LPARAM(0)) }
        .expect("the window thread is told to stop");
    thread.join().expect("the window thread ends");
    assert!(
        matches!(refused, Err(InjectError::Refused(InputRefusal::OwnWindow))),
        "{refused:?}"
    );
}

/// A borrowed top-level window of this process, for wry to put a web view into.
struct ParentWindow(isize);

impl raw_window_handle::HasWindowHandle for ParentWindow {
    fn window_handle(
        &self,
    ) -> Result<raw_window_handle::WindowHandle<'_>, raw_window_handle::HandleError> {
        let hwnd = std::num::NonZeroIsize::new(self.0)
            .ok_or(raw_window_handle::HandleError::Unavailable)?;
        let raw = raw_window_handle::RawWindowHandle::Win32(
            raw_window_handle::Win32WindowHandle::new(hwnd),
        );
        // SAFETY: the window lives on the thread that builds and keeps the web view, until that thread ends.
        Ok(unsafe { raw_window_handle::WindowHandle::borrow_raw(raw) })
    }
}

const WEB_PAGE: &str = "<html><body style='margin:0'><input id=f autofocus style='width:100%;height:100%;font-size:40px'></body></html>";

/// The process of the window under `point`, read without the checks under test.
fn process_at(point: windows::Win32::Foundation::POINT) -> u32 {
    let mut pid = 0u32;
    // SAFETY: plain queries; `pid` is a valid out-parameter.
    unsafe { GetWindowThreadProcessId(WindowFromPoint(point), Some(&mut pid)) };
    pid
}

/// Opens this process's own top-level window filled with a WebView2 page (an input field), as the House and the Access
/// login are, and runs `test` with the centre of the page once WebView2's own process draws it. The window and the web
/// view live on a thread of their own, which pumps their messages.
fn with_own_web_view(test: impl FnOnce(OsPoint)) {
    let (opened_tx, opened_rx) = mpsc::sync_channel(1);
    let thread = std::thread::spawn(move || {
        // SAFETY: WebView2 needs a single-threaded apartment on the thread that owns it.
        unsafe {
            windows::Win32::System::Com::CoInitializeEx(
                None,
                windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
            )
        }
        .ok()
        .expect("COM starts");
        // SAFETY: plain query.
        let thread_id = unsafe { GetCurrentThreadId() };
        run_window(|controls| {
            // SAFETY: plain query for the top-level window of a control this thread just made.
            let top = unsafe {
                windows::Win32::UI::WindowsAndMessaging::GetAncestor(
                    hwnd(controls.field),
                    windows::Win32::UI::WindowsAndMessaging::GA_ROOT,
                )
            };
            let bounds = wry::Rect {
                position: wry::dpi::LogicalPosition::new(0, 0).into(),
                size: wry::dpi::LogicalSize::new(600, 200).into(),
            };
            let web_view = wry::WebViewBuilder::new()
                .with_html(WEB_PAGE)
                .with_bounds(bounds)
                .build_as_child(&ParentWindow(top.0 as isize));
            let web_view = web_view.expect("WebView2 opens");
            // Kept alive for as long as this thread pumps messages.
            std::mem::forget(web_view);
            opened_tx
                .send((thread_id, top.0 as isize))
                .expect("the test waits");
        });
    });
    let (thread_id, top) = opened_rx
        .recv()
        .expect("the web view thread reports its window");
    let _pixels = PhysicalPixels::enter();
    let mut rect = RECT::default();
    // SAFETY: `rect` is a valid out-parameter.
    unsafe { GetWindowRect(hwnd(top), &mut rect) }.expect("the window has a rectangle");
    let rect = pixel_rect(rect);
    let centre = windows::Win32::Foundation::POINT {
        x: rect.left + 300,
        y: rect.top + 120,
    };
    // SAFETY: plain query.
    let own = unsafe { windows::Win32::System::Threading::GetCurrentProcessId() };
    step("waiting for WebView2's own process to draw the page");
    let drawn = eventually(|| {
        let pid = process_at(centre);
        pid != 0 && pid != own
    });
    if drawn {
        test(OsPoint {
            x: f64::from(centre.x),
            y: f64::from(centre.y),
        });
    }
    // SAFETY: posting to the web view thread started above.
    unsafe { PostThreadMessageW(thread_id, WM_QUIT, WPARAM(0), LPARAM(0)) }
        .expect("the web view thread is told to stop");
    thread.join().expect("the web view thread ends");
    assert!(
        drawn,
        "the page under the pointer never belonged to WebView2's own process; the test would prove nothing"
    );
}

#[test]
#[ignore = "needs a Windows desktop; see the module documentation"]
fn a_click_into_this_processs_web_view_is_refused_though_webview2_draws_it() {
    let _limit = TimeLimit::new(
        "a_click_into_this_processs_web_view_is_refused_though_webview2_draws_it",
        TEST_LIMIT,
    );
    require_disposable_machine();
    with_own_web_view(|at| {
        step("clicking into the web view");
        let refused = inject(&[
            OsInput::Move(at),
            OsInput::Button {
                at,
                button: MouseButton::Left,
                down: true,
                clicks: 1,
            },
        ]);
        assert!(
            matches!(refused, Err(InjectError::Refused(InputRefusal::OwnWindow))),
            "{refused:?}"
        );
    });
}

#[test]
#[ignore = "needs a Windows desktop; see the module documentation"]
fn typing_while_this_processs_web_view_has_the_keyboard_is_refused() {
    let _limit = TimeLimit::new(
        "typing_while_this_processs_web_view_has_the_keyboard_is_refused",
        TEST_LIMIT,
    );
    require_disposable_machine();
    with_own_web_view(|at| {
        step("giving the web view the keyboard with a real click");
        let foreign = |down| INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx: 0,
                    dy: 0,
                    mouseData: 0,
                    dwFlags: if down {
                        MOUSEEVENTF_LEFTDOWN
                    } else {
                        MOUSEEVENTF_LEFTUP
                    },
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        };
        // Moves the pointer there with this crate's injection (moves always pass), then clicks outside it, as a person.
        inject(&[OsInput::Move(at)]).expect("a move is injected");
        // SAFETY: two fully initialised INPUTs of the size passed.
        unsafe { SendInput(&[foreign(true), foreign(false)], size_of::<INPUT>() as i32) };
        std::thread::sleep(Duration::from_millis(500));
        step("typing");
        let refused = inject(&[OsInput::Text("hello".into())]);
        assert!(
            matches!(refused, Err(InjectError::Refused(InputRefusal::OwnWindow))),
            "{refused:?}"
        );
    });
}

#[test]
#[ignore = "needs a Windows desktop; see the module documentation"]
fn typed_text_and_keys_arrive_in_the_focused_field() {
    let _limit = TimeLimit::new(
        "typed_text_and_keys_arrive_in_the_focused_field",
        TEST_LIMIT,
    );
    let window = TestWindow::open();
    window.click(window.field);
    inject(&[OsInput::Text("héllo 好 😀".into())]).expect("text is injected");
    assert!(
        eventually(|| window.text(window.field) == "héllo 好 😀"),
        "field holds {:?}",
        window.text(window.field)
    );
    let shift_a = [
        OsInput::Key {
            key: KeyCode::ShiftLeft,
            down: true,
        },
        OsInput::Key {
            key: KeyCode::KeyA,
            down: true,
        },
        OsInput::Key {
            key: KeyCode::KeyA,
            down: false,
        },
        OsInput::Key {
            key: KeyCode::ShiftLeft,
            down: false,
        },
    ];
    inject(&shift_a).expect("keys are injected");
    assert!(
        eventually(|| window.text(window.field).ends_with('A')),
        "field holds {:?}",
        window.text(window.field)
    );
}

#[test]
#[ignore = "needs a Windows desktop; see the module documentation"]
fn ui_automation_lists_the_controls_and_never_a_password() {
    let _limit = TimeLimit::new(
        "ui_automation_lists_the_controls_and_never_a_password",
        TEST_LIMIT,
    );
    let window = TestWindow::open();
    let _pixels = PhysicalPixels::enter();
    window.set_text(window.field, "visible text");
    let desktop = virtual_desktop();
    let display = OsRect {
        x: f64::from(desktop.left),
        y: f64::from(desktop.top),
        w: f64::from(desktop.width()),
        h: f64::from(desktop.height()),
    };
    let foreground = Automation::default()
        .foreground(display, 150)
        .expect("UI Automation answers");
    assert_eq!(foreground.title.as_deref(), Some(TITLE));
    let find = |role: Role| {
        foreground
            .elements
            .iter()
            .find(|element| element.role == role)
    };
    // The title bar's Minimize, Maximize and Close are buttons too.
    let send = foreground
        .elements
        .iter()
        .find(|element| element.role == Role::Button && element.label == "Send");
    let send = send.expect("the Send button is listed");
    assert!(send.frame.w > 0.0 && send.frame.h > 0.0);
    assert_eq!(
        find(Role::TextField)
            .expect("the text field is listed")
            .value
            .as_deref(),
        Some("visible text")
    );
    let password = find(Role::PasswordField).expect("the password field is listed");
    assert_eq!(password.value, None);
    assert!(!format!("{foreground:?}").contains(SECRET));
}

#[test]
#[ignore = "needs a Windows desktop; see the module documentation"]
fn the_element_under_a_click_is_the_control_there_and_nothing_over_plain_text() {
    let _limit = TimeLimit::new(
        "the_element_under_a_click_is_the_control_there_and_nothing_over_plain_text",
        TEST_LIMIT,
    );
    let window = TestWindow::open();
    let _pixels = PhysicalPixels::enter();
    let automation = Automation::default();
    let point = |control: isize| {
        let at = window.centre(control);
        windows::Win32::Foundation::POINT {
            x: at.x as i32,
            y: at.y as i32,
        }
    };
    let send = automation
        .element_at(point(window.send))
        .expect("UI Automation answers")
        .expect("the Send button is found");
    assert_eq!((send.role, send.label.as_str()), (Role::Button, "Send"));
    assert!(send.frame.w > 0.0 && send.frame.h > 0.0);
    assert_eq!(
        automation
            .element_at(point(window.label))
            .expect("UI Automation answers"),
        None
    );
    let field = automation
        .element_at(point(window.field))
        .expect("UI Automation answers")
        .expect("the field is found");
    assert_eq!((field.role, field.value), (Role::TextField, None));
}

#[test]
#[ignore = "needs a Windows desktop; see the module documentation"]
fn focus_names_the_focused_button_and_this_executable() {
    let _limit = TimeLimit::new(
        "focus_names_the_focused_button_and_this_executable",
        TEST_LIMIT,
    );
    let window = TestWindow::open();
    window.click(window.send);
    let automation = Automation::default();
    assert!(eventually(|| automation
        .focus()
        .is_ok_and(
            |focus| focus.focused_button.as_deref() == Some("Send")
        )));
    let focus = automation.focus().expect("UI Automation answers");
    assert!(
        focus
            .executable
            .is_some_and(|exe| exe.to_lowercase().ends_with(".exe"))
    );
    window.click(window.field);
    assert!(eventually(|| automation
        .focus()
        .is_ok_and(|focus| focus.focused_button.is_none())));
}

/// A low-level mouse event as a hook saw it: message, flags and `dwExtraInfo`.
type SeenMouseEvent = (u32, u32, usize);

thread_local! {
    static OBSERVED: std::cell::RefCell<Vec<SeenMouseEvent>> = const { std::cell::RefCell::new(Vec::new()) };
}

unsafe extern "system" fn observing_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        // SAFETY: for HC_ACTION, Windows passes a valid MSLLHOOKSTRUCT in lparam.
        let event = unsafe { &*(lparam.0 as *const MSLLHOOKSTRUCT) };
        OBSERVED
            .with_borrow_mut(|seen| seen.push((wparam.0 as u32, event.flags, event.dwExtraInfo)));
    }
    // SAFETY: passing the event on unchanged.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

/// Every low-level mouse event while `during` runs and shortly after, exactly as Windows hands it to hooks.
fn observe_mouse(during: impl FnOnce()) -> Vec<SeenMouseEvent> {
    let (ready_tx, ready_rx) = mpsc::sync_channel(1);
    let observer = std::thread::spawn(move || {
        // SAFETY: a low-level hook of this thread, pumped by this thread's message loop until WM_QUIT, then removed.
        unsafe {
            let module = GetModuleHandleW(PCWSTR::null()).expect("module handle");
            let hook = SetWindowsHookExW(WH_MOUSE_LL, Some(observing_hook), Some(module.into()), 0)
                .expect("the hook goes in");
            ready_tx.send(GetCurrentThreadId()).expect("the test waits");
            let mut message = MSG::default();
            while GetMessageW(&mut message, None, 0, 0).0 > 0 {
                DispatchMessageW(&message);
            }
            let _ = UnhookWindowsHookEx(hook);
        }
        OBSERVED.take()
    });
    let thread_id = ready_rx.recv().expect("the observer starts");
    during();
    std::thread::sleep(Duration::from_millis(500));
    // SAFETY: posting to the observer thread started above.
    unsafe { PostThreadMessageW(thread_id, WM_QUIT, WPARAM(0), LPARAM(0)) }
        .expect("the observer is told to stop");
    observer.join().expect("the observer ends")
}

#[test]
#[ignore = "needs a Windows desktop; see the module documentation"]
fn injected_mouse_events_reach_hooks_flagged_and_marked() {
    let _limit = TimeLimit::new(
        "injected_mouse_events_reach_hooks_flagged_and_marked",
        TEST_LIMIT,
    );
    let window = TestWindow::open();
    let _pixels = PhysicalPixels::enter();
    let at = window.centre(window.password);
    let seen = observe_mouse(|| {
        inject(&[OsInput::Move(at), OsInput::Wheel { at, dx: 0, dy: 100 }])
            .expect("input is injected")
    });
    println!("low-level mouse events (message, flags, dwExtraInfo): {seen:x?}");
    assert!(!seen.is_empty(), "the hook saw nothing");
    let unmarked: Vec<_> = seen
        .iter()
        .filter(|(_, flags, extra)| flags & LLMHF_INJECTED == 0 || *extra != INJECTED_MARK)
        .collect();
    assert!(
        unmarked.is_empty(),
        "events without the injected flag or this crate's mark: {unmarked:x?} of {seen:x?}"
    );
}

#[test]
#[ignore = "needs a Windows desktop; see the module documentation"]
fn the_watch_ignores_our_own_input_and_reports_anyone_elses() {
    let _limit = TimeLimit::new(
        "the_watch_ignores_our_own_input_and_reports_anyone_elses",
        TEST_LIMIT,
    );
    let window = TestWindow::open();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&seen);
    let watch = HookWatch::start(Arc::new(move |input| {
        sink.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(input)
    }))
    .expect("hooks go in");
    let _pixels = PhysicalPixels::enter();
    let at = window.centre(window.password);
    inject(&[OsInput::Move(at), OsInput::Wheel { at, dx: 0, dy: 100 }]).expect("input is injected");
    std::thread::sleep(Duration::from_millis(500));
    let reported = seen.lock().unwrap_or_else(PoisonError::into_inner).clone();
    assert!(
        reported.is_empty(),
        "our own input was reported as the person's: {reported:?}"
    );
    // A relative move without this crate's mark, as another program (or a person) would cause.
    let foreign = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: 5,
                dy: 5,
                mouseData: 0,
                dwFlags: MOUSEEVENTF_MOVE,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    // SAFETY: one fully initialised INPUT of the size passed.
    unsafe { SendInput(&[foreign], size_of::<INPUT>() as i32) };
    assert!(eventually(|| seen
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .contains(&PersonInput::MouseMoved)));
    drop(watch);
}

/// One frame a test capture delivered: when it arrived, its size and what changed.
struct RecordedFrame {
    arrived: Instant,
    width: u32,
    height: u32,
    changed: Vec<PixelRect>,
}

/// A running capture that keeps a record of every frame, for tests to look through.
struct FrameRecorder {
    frames: Arc<Mutex<Vec<RecordedFrame>>>,
    capture: Capture,
}

impl FrameRecorder {
    fn start() -> Self {
        step("opening screen capture");
        let frames = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&frames);
        let capture = Capture::start(move |frame| {
            let recorded = RecordedFrame {
                arrived: Instant::now(),
                width: frame.width,
                height: frame.height,
                changed: frame.changed.to_vec(),
            };
            sink.lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(recorded);
        })
        .expect("screen capture opens");
        println!("capture method: {}", capture.method());
        let recorder = Self { frames, capture };
        step("waiting for the first captured frame");
        assert!(eventually(|| recorder.count() > 0), "no first frame");
        step("running the test's own steps");
        recorder
    }

    fn count(&self) -> usize {
        self.frames
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }

    /// When the first frame after the first `skip` ones arrived whose changes touch `area` (screen pixels).
    fn first_change(&self, skip: usize, area: PixelRect) -> Option<Instant> {
        let frames = self.frames.lock().unwrap_or_else(PoisonError::into_inner);
        let touches = |frame: &&RecordedFrame| {
            frame
                .changed
                .iter()
                .any(|rect| rect.clipped_to(area).is_some())
        };
        frames
            .iter()
            .skip(skip)
            .find(touches)
            .map(|frame| frame.arrived)
    }

    /// How long after `change` ran the capture delivered a frame whose changes touch `area`.
    fn latency(&self, area: PixelRect, change: impl FnOnce()) -> Duration {
        let skip = self.count();
        let started = Instant::now();
        change();
        let mut seen = None;
        assert!(
            eventually(|| {
                seen = self.first_change(skip, area);
                seen.is_some()
            }),
            "the change never reached a captured frame"
        );
        seen.expect("checked above") - started
    }
}

/// `control`'s rectangle in pixels of the captured screen. The caller holds a PhysicalPixels scope.
fn on_screen(window: &TestWindow, control: isize) -> PixelRect {
    let screen = primary_monitor().expect("a primary display").bounds;
    let rect = window.rect(control);
    PixelRect {
        left: rect.left - screen.left,
        top: rect.top - screen.top,
        right: rect.right - screen.left,
        bottom: rect.bottom - screen.top,
    }
}

/// Prints `samples` as median, 90th percentile and maximum, and adds them to the CI job summary when there is one.
fn publish(what: &str, mut samples: Vec<Duration>) {
    samples.sort();
    let at = |fraction: f64| {
        samples[((samples.len() - 1) as f64 * fraction).round() as usize].as_secs_f64() * 1000.0
    };
    let line = format!(
        "| {what} | {} | {:.1} ms | {:.1} ms | {:.1} ms |",
        samples.len(),
        at(0.5),
        at(0.9),
        at(1.0)
    );
    println!("{line}");
    if let Some(summary) = std::env::var_os("GITHUB_STEP_SUMMARY") {
        use std::io::Write;
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(summary)
            .expect("the job summary opens");
        writeln!(
            file,
            "\n| Windows | samples | median | p90 | max |\n|---|---|---|---|---|\n{line}"
        )
        .expect("the job summary takes a line");
    }
}

const LATENCY_SAMPLES: usize = 30;
/// Between samples, so that one change has reached the screen before the next starts.
const SAMPLE_PAUSE: Duration = Duration::from_millis(150);

#[test]
#[ignore = "needs a Windows desktop; see the module documentation"]
fn capture_delivers_the_whole_screen_first_and_then_what_changed() {
    let _limit = TimeLimit::new(
        "capture_delivers_the_whole_screen_first_and_then_what_changed",
        TEST_LIMIT,
    );
    let window = TestWindow::open();
    let _pixels = PhysicalPixels::enter();
    let screen = primary_monitor().expect("a primary display").bounds;
    let recorder = FrameRecorder::start();
    {
        let frames = recorder
            .frames
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let first = &frames[0];
        assert_eq!(
            (first.width as i32, first.height as i32),
            (screen.width(), screen.height())
        );
        assert_eq!(
            first.changed,
            [PixelRect {
                left: 0,
                top: 0,
                right: first.width as i32,
                bottom: first.height as i32
            }]
        );
    }
    window.click(window.field);
    let typed = recorder.latency(on_screen(&window, window.field), || {
        inject(&[OsInput::Text("changed".into())]).expect("text is injected")
    });
    assert!(typed < SETTLE);
}

#[test]
#[ignore = "needs a Windows desktop; see the module documentation"]
fn latency_from_a_screen_change_and_from_input_to_the_captured_frame() {
    // Sixty samples of at most a few hundred milliseconds each.
    let _limit = TimeLimit::new(
        "latency_from_a_screen_change_and_from_input_to_the_captured_frame",
        3 * TEST_LIMIT,
    );
    let window = TestWindow::open();
    let _pixels = PhysicalPixels::enter();
    let recorder = FrameRecorder::start();
    let (label, check) = (
        on_screen(&window, window.label),
        on_screen(&window, window.check),
    );
    // Focus on the check box: from then on nothing on the window blinks, and Space toggles the box.
    window.click(window.check);
    std::thread::sleep(SAMPLE_PAUSE);
    let mut drawn = Vec::with_capacity(LATENCY_SAMPLES);
    let mut toggled = Vec::with_capacity(LATENCY_SAMPLES);
    for sample in 0..LATENCY_SAMPLES {
        drawn.push(recorder.latency(label, || window.set_text(window.label, &sample.to_string())));
        std::thread::sleep(SAMPLE_PAUSE);
        let space = [
            OsInput::Key {
                key: KeyCode::Space,
                down: true,
            },
            OsInput::Key {
                key: KeyCode::Space,
                down: false,
            },
        ];
        toggled.push(recorder.latency(check, || inject(&space).expect("Space is injected")));
        std::thread::sleep(SAMPLE_PAUSE);
    }
    // Figures from the fallback say nothing about desktop duplication, which a normal PC uses: label every row.
    let method = recorder.capture.method();
    publish(
        &format!("screen change → captured frame (label redrawn by its app), {method}"),
        drawn,
    );
    publish(
        &format!(
            "input → visible change in a captured frame (Space toggles a check box), {method}"
        ),
        toggled,
    );
}

/// Sets the primary display to `width` × `height` for this session only, as a person would in Display settings.
fn set_resolution(width: u32, height: u32) {
    use windows::Win32::Graphics::Gdi::{
        CDS_TYPE, ChangeDisplaySettingsExW, DEVMODEW, DISP_CHANGE_SUCCESSFUL, DM_PELSHEIGHT,
        DM_PELSWIDTH, ENUM_CURRENT_SETTINGS, EnumDisplaySettingsW,
    };
    let mut mode = DEVMODEW {
        dmSize: size_of::<DEVMODEW>() as u16,
        ..Default::default()
    };
    // SAFETY: `mode` is a properly sized DEVMODEW, read and then passed back to Windows.
    unsafe {
        EnumDisplaySettingsW(PCWSTR::null(), ENUM_CURRENT_SETTINGS, &mut mode)
            .ok()
            .expect("the current mode can be read");
        mode.dmPelsWidth = width;
        mode.dmPelsHeight = height;
        mode.dmFields = DM_PELSWIDTH | DM_PELSHEIGHT;
        let changed =
            ChangeDisplaySettingsExW(PCWSTR::null(), Some(&mode), None, CDS_TYPE(0), None);
        assert_eq!(
            changed, DISP_CHANGE_SUCCESSFUL,
            "the display driver refused {width}x{height}"
        );
    }
}

/// Puts the display back to 1920 × 1080 however the test ends, so later tests see the size they expect.
struct RestoreResolution;

impl Drop for RestoreResolution {
    fn drop(&mut self) {
        set_resolution(1920, 1080);
    }
}

#[test]
#[ignore = "needs a Windows desktop; see the module documentation"]
fn after_a_resolution_change_the_display_and_the_captured_frames_follow() {
    let _limit = TimeLimit::new(
        "after_a_resolution_change_the_display_and_the_captured_frames_follow",
        TEST_LIMIT,
    );
    require_disposable_machine();
    let _pixels = PhysicalPixels::enter();
    let recorder = FrameRecorder::start();
    let before = primary_monitor().expect("a primary display").bounds;
    let _restore = RestoreResolution;
    step("changing the resolution to 1280x720");
    set_resolution(1280, 720);
    let after = primary_monitor().expect("a primary display").bounds;
    println!(
        "primary display {}x{} → {}x{}",
        before.width(),
        before.height(),
        after.width(),
        after.height()
    );
    assert_eq!((after.width(), after.height()), (1280, 720));
    let platform = super::WindowsPlatform::new().expect("the platform starts");
    let display = crate::platform::Platform::display(&platform).expect("the display is read");
    assert_eq!(
        (display.size.width, display.size.height, display.scale),
        (1280, 720, 1.0)
    );
    step("waiting for a whole frame of the new size");
    let whole_new_frame = || {
        let frames = recorder
            .frames
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        frames.iter().any(|f| {
            (f.width, f.height) == (1280, 720)
                && f.changed
                    == [PixelRect {
                        left: 0,
                        top: 0,
                        right: 1280,
                        bottom: 720,
                    }]
        })
    };
    assert!(
        eventually(whole_new_frame),
        "no whole 1280x720 frame after the change; capture method {}",
        recorder.capture.method()
    );
}

/// An overlay that shows nothing and never has the keyboard, for driving `DesktopHost` as a viewer would.
struct QuietOverlay;

impl crate::overlay::Overlay for QuietOverlay {
    fn show(&self, _text: &str, _marks: &[OsRect]) {}
    fn ask(&self, _question: crate::overlay::Question, _reply: crate::overlay::ConfirmReply) {}
    fn withdraw_question(&self) {}
    fn agents_stopped(&self, _reason: crate::error::StopReason) {}
    fn viewers_lost(&self) {
        println!("the device ended the viewers' sessions: the capture was lost for good");
    }
    fn sessions_changed(&self, _sessions: &[agenthub_core::host::SessionInfo]) {}
    fn excluded_windows(&self) -> Vec<u32> {
        Vec::new()
    }
    fn pass_through_windows(&self) -> Vec<u32> {
        Vec::new()
    }
    fn has_keyboard(&self) -> bool {
        false
    }
}

#[test]
#[ignore = "needs a Windows desktop; see the module documentation"]
fn a_viewer_is_refused_after_a_resolution_change_until_the_new_picture_is_out_and_then_lands_right()
{
    use agenthub_core::host::{DeviceHost, FrameSink, InputEvent, MouseButton as WireButton};
    let _limit = TimeLimit::new(
        "a_viewer_is_refused_after_a_resolution_change_until_the_new_picture_is_out_and_then_lands_right",
        TEST_LIMIT,
    );
    let window = TestWindow::open();
    let host = crate::DesktopHost::new(Arc::new(QuietOverlay)).expect("the device host starts");
    let sizes = Arc::new(Mutex::new(Vec::<(u32, u32)>::new()));
    let sink = Arc::clone(&sizes);
    host.start_capture(FrameSink::from_fn(move |frame| {
        sink.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((frame.width, frame.height))
    }))
    .expect("the viewer's capture starts");
    assert!(
        eventually(|| sizes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(&(1920, 1080))),
        "no 1920x1080 picture"
    );
    let _restore = RestoreResolution;
    step("changing the resolution to 1280x720");
    set_resolution(1280, 720);
    let probe = [InputEvent::Move { x: 5, y: 5 }];
    let refused = host.input(&probe);
    println!("input right after the change: {refused:?}");
    assert!(
        refused.is_err(),
        "input right after the change went through"
    );
    step("waiting for the first 1280x720 picture to reach the viewer");
    // Each input lets the device notice the change; a viewer sends input all the time.
    let mut last = refused;
    let new_picture = eventually(|| {
        last = host.input(&probe);
        sizes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(&(1280, 720))
    });
    let seen = sizes
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .rev()
        .take(5)
        .copied()
        .collect::<Vec<_>>();
    assert!(
        new_picture,
        "no 1280x720 picture after the change; last input: {last:?}; newest picture sizes {seen:?}"
    );
    assert!(
        eventually(|| host.input(&probe).is_ok()),
        "input still refused after the new picture went out: {:?}",
        host.input(&probe)
    );
    step("clicking the text field where the new picture shows it and typing");
    let _pixels = PhysicalPixels::enter();
    let screen = primary_monitor().expect("a primary display").bounds;
    let field = window.rect(window.field);
    let (x, y) = (
        field.left + field.width() / 2 - screen.left,
        field.top + field.height() / 2 - screen.top,
    );
    let click = [
        InputEvent::Move { x, y },
        InputEvent::Down {
            x,
            y,
            button: WireButton::Left,
        },
        InputEvent::Up {
            x,
            y,
            button: WireButton::Left,
        },
        InputEvent::Text {
            text: "after".into(),
        },
    ];
    host.input(&click)
        .expect("the viewer's click and text go in");
    assert!(
        eventually(|| window.text(window.field).ends_with("after")),
        "field holds {:?}",
        window.text(window.field)
    );
    host.stop_capture();
}

#[test]
#[ignore = "needs a Windows desktop; see the module documentation"]
fn the_start_menu_lists_notepad() {
    let _limit = TimeLimit::new("the_start_menu_lists_notepad", TEST_LIMIT);
    require_disposable_machine();
    let apps = super::apps::on_shell_thread(super::apps::installed_apps)
        .expect("the Apps folder can be listed");
    let names: Vec<&str> = apps.iter().map(|app| app.name.as_str()).collect();
    assert!(
        super::app_names::best_app("notepad", names.iter().copied()).is_some(),
        "apps: {names:?}"
    );
}
