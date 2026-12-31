//! Tests against the real desktop: they capture the screen, move the pointer, type and read UI Automation, all in a test
//! window this file opens. They are ignored by default and run only on a disposable Windows machine (the CI runner):
//!
//!   AGENTHUB_DEVICE_LIVE_TESTS=disposable-runner cargo test -p agenthub-device --lib windows::live_tests -- --ignored --test-threads=1
//!
//! One at a time, because they share the one pointer, keyboard focus and screen. Without that environment variable they
//! refuse to start, so `--ignored` alone on someone's own PC does not take over their mouse and keyboard.

use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_MOVE, MOUSEINPUT, SendInput};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, ES_AUTOHSCROLL, ES_PASSWORD, GetMessageW, GetWindowRect, GetWindowTextW, MSG,
    PostThreadMessageW, RegisterClassW, SW_SHOW, SetForegroundWindow, SetWindowTextW, ShowWindow, TranslateMessage, WINDOW_EX_STYLE,
    WINDOW_STYLE, WM_QUIT, WNDCLASSW, WS_BORDER, WS_CHILD, WS_EX_TOPMOST, WS_OVERLAPPEDWINDOW, WS_VISIBLE,
};
use windows::core::{HSTRING, PCWSTR, w};

use super::capture::Capture;
use super::display::{PhysicalPixels, pixel_rect, primary_monitor, virtual_desktop};
use super::geometry::PixelRect;
use super::hooks::HookWatch;
use super::input::inject;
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

unsafe extern "system" fn window_procedure(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // SAFETY: forwarding the message unchanged to the default procedure.
    unsafe { DefWindowProcW(window, message, wparam, lparam) }
}

/// A top-level window with a text field, a password field and a "Send" button, run by a thread of its own.
struct TestWindow {
    thread_id: u32,
    thread: Option<JoinHandle<()>>,
    field: isize,
    password: isize,
    send: isize,
}

fn hwnd(raw: isize) -> HWND {
    HWND(raw as *mut _)
}

fn child(parent: HWND, class: PCWSTR, text: &str, style: i32, x: i32) -> HWND {
    // SAFETY: creates a standard control in a window of this thread.
    unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class,
            &HSTRING::from(text),
            WS_CHILD | WS_VISIBLE | WS_BORDER | WINDOW_STYLE(style as u32),
            x,
            20,
            150,
            30,
            Some(parent),
            None,
            None,
            None,
        )
        .expect("a control is created")
    }
}

fn run_window(created: mpsc::SyncSender<(u32, isize, isize, isize)>) {
    // SAFETY: registers a class and creates windows owned by this thread, then pumps their messages until WM_QUIT.
    unsafe {
        let instance = GetModuleHandleW(PCWSTR::null()).expect("module handle");
        let class = WNDCLASSW { lpfnWndProc: Some(window_procedure), hInstance: instance.into(), lpszClassName: w!("AgentHubDeviceTest"), ..Default::default() };
        RegisterClassW(&class);
        let window = CreateWindowExW(
            WS_EX_TOPMOST,
            w!("AgentHubDeviceTest"),
            &HSTRING::from(TITLE),
            WS_OVERLAPPEDWINDOW | WS_VISIBLE,
            100,
            100,
            600,
            200,
            None,
            None,
            Some(instance.into()),
            None,
        )
        .expect("the test window is created");
        let field = child(window, w!("EDIT"), "", ES_AUTOHSCROLL, 10);
        let password = child(window, w!("EDIT"), SECRET, ES_PASSWORD | ES_AUTOHSCROLL, 170);
        let send = child(window, w!("BUTTON"), "Send", 0, 330);
        let _ = ShowWindow(window, SW_SHOW);
        let _ = SetForegroundWindow(window);
        created.send((GetCurrentThreadId(), field.0 as isize, password.0 as isize, send.0 as isize)).expect("the test waits");
        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
        let _ = DestroyWindow(window);
    }
}

impl TestWindow {
    fn open() -> Self {
        require_disposable_machine();
        let (created_tx, created_rx) = mpsc::sync_channel(1);
        let thread = std::thread::spawn(move || run_window(created_tx));
        let (thread_id, field, password, send) = created_rx.recv().expect("the window thread reports its window");
        let test_window = Self { thread_id, thread: Some(thread), field, password, send };
        // Clicking the window makes it the foreground window even when this process was not allowed to take focus.
        test_window.click(test_window.field);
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
        OsPoint { x: f64::from(rect.left + rect.width() / 2), y: f64::from(rect.top + rect.height() / 2) }
    }

    fn click(&self, control: isize) {
        let _pixels = PhysicalPixels::enter();
        let at = self.centre(control);
        let press = |down| OsInput::Button { at, button: MouseButton::Left, down, clicks: 1 };
        inject(&[OsInput::Move(at), press(true), press(false)]).expect("the click is injected");
    }

    fn text(&self, control: isize) -> String {
        let mut buffer = [0u16; 256];
        // SAFETY: the buffer's length is passed with it.
        let len = unsafe { GetWindowTextW(hwnd(control), &mut buffer) };
        String::from_utf16_lossy(&buffer[..len.max(0) as usize])
    }
}

impl Drop for TestWindow {
    fn drop(&mut self) {
        // SAFETY: posting to the window thread this value owns.
        let _ = unsafe { PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0)) };
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[test]
#[ignore = "needs a Windows desktop; see the module documentation"]
fn typed_text_and_keys_arrive_in_the_focused_field() {
    let window = TestWindow::open();
    window.click(window.field);
    inject(&[OsInput::Text("héllo 好 😀".into())]).expect("text is injected");
    assert!(eventually(|| window.text(window.field) == "héllo 好 😀"), "field holds {:?}", window.text(window.field));
    let shift_a = [
        OsInput::Key { key: KeyCode::ShiftLeft, down: true },
        OsInput::Key { key: KeyCode::KeyA, down: true },
        OsInput::Key { key: KeyCode::KeyA, down: false },
        OsInput::Key { key: KeyCode::ShiftLeft, down: false },
    ];
    inject(&shift_a).expect("keys are injected");
    assert!(eventually(|| window.text(window.field).ends_with('A')), "field holds {:?}", window.text(window.field));
}

#[test]
#[ignore = "needs a Windows desktop; see the module documentation"]
fn ui_automation_lists_the_controls_and_never_a_password() {
    let window = TestWindow::open();
    let _pixels = PhysicalPixels::enter();
    // SAFETY: sets the text of a control of the test window, whose thread answers the message.
    unsafe { SetWindowTextW(hwnd(window.field), w!("visible text")).expect("the field takes text") };
    let desktop = virtual_desktop();
    let display = OsRect { x: f64::from(desktop.left), y: f64::from(desktop.top), w: f64::from(desktop.width()), h: f64::from(desktop.height()) };
    let foreground = Automation::default().foreground(display, 150).expect("UI Automation answers");
    assert_eq!(foreground.title.as_deref(), Some(TITLE));
    let find = |role: Role| foreground.elements.iter().find(|element| element.role == role);
    // The title bar's Minimize, Maximize and Close are buttons too.
    let send = foreground.elements.iter().find(|element| element.role == Role::Button && element.label == "Send");
    let send = send.expect("the Send button is listed");
    assert!(send.frame.w > 0.0 && send.frame.h > 0.0);
    assert_eq!(find(Role::TextField).expect("the text field is listed").value.as_deref(), Some("visible text"));
    let password = find(Role::PasswordField).expect("the password field is listed");
    assert_eq!(password.value, None);
    assert!(!format!("{foreground:?}").contains(SECRET));
}

#[test]
#[ignore = "needs a Windows desktop; see the module documentation"]
fn focus_names_the_focused_button_and_this_executable() {
    let window = TestWindow::open();
    window.click(window.send);
    let automation = Automation::default();
    assert!(eventually(|| automation.focus().is_ok_and(|focus| focus.focused_button.as_deref() == Some("Send"))));
    let focus = automation.focus().expect("UI Automation answers");
    assert!(focus.executable.is_some_and(|exe| exe.to_lowercase().ends_with(".exe")));
    window.click(window.field);
    assert!(eventually(|| automation.focus().is_ok_and(|focus| focus.focused_button.is_none())));
}

#[test]
#[ignore = "needs a Windows desktop; see the module documentation"]
fn the_watch_ignores_our_own_input_and_reports_anyone_elses() {
    let window = TestWindow::open();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&seen);
    let watch = HookWatch::start(Arc::new(move |input| sink.lock().unwrap_or_else(PoisonError::into_inner).push(input))).expect("hooks go in");
    let _pixels = PhysicalPixels::enter();
    let at = window.centre(window.password);
    inject(&[OsInput::Move(at), OsInput::Wheel { at, dx: 0, dy: 100 }]).expect("input is injected");
    std::thread::sleep(Duration::from_millis(500));
    assert!(seen.lock().unwrap_or_else(PoisonError::into_inner).is_empty(), "our own input was reported");
    // A relative move without this crate's mark, as another program (or a person) would cause.
    let foreign = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 { mi: MOUSEINPUT { dx: 5, dy: 5, mouseData: 0, dwFlags: MOUSEEVENTF_MOVE, time: 0, dwExtraInfo: 0 } },
    };
    // SAFETY: one fully initialised INPUT of the size passed.
    unsafe { SendInput(&[foreign], size_of::<INPUT>() as i32) };
    assert!(eventually(|| seen.lock().unwrap_or_else(PoisonError::into_inner).contains(&PersonInput::MouseMoved)));
    drop(watch);
}

#[test]
#[ignore = "needs a Windows desktop; see the module documentation"]
fn capture_delivers_the_whole_screen_first_and_then_what_changed() {
    let window = TestWindow::open();
    let _pixels = PhysicalPixels::enter();
    let screen = primary_monitor().expect("a primary display").bounds;
    let frames = Arc::new(Mutex::new(Vec::<(u32, u32, Vec<PixelRect>)>::new()));
    let sink = Arc::clone(&frames);
    let capture = Capture::start(move |frame| {
        sink.lock().unwrap_or_else(PoisonError::into_inner).push((frame.width, frame.height, frame.changed.to_vec()));
    })
    .expect("desktop duplication opens");
    assert!(eventually(|| !frames.lock().unwrap_or_else(PoisonError::into_inner).is_empty()), "no first frame");
    let (width, height, changed) = frames.lock().unwrap_or_else(PoisonError::into_inner)[0].clone();
    assert_eq!((width as i32, height as i32), (screen.width(), screen.height()));
    assert_eq!(changed, [PixelRect { left: 0, top: 0, right: width as i32, bottom: height as i32 }]);
    let field = window.rect(window.field);
    let field_on_screen = PixelRect { left: field.left - screen.left, top: field.top - screen.top, right: field.right - screen.left, bottom: field.bottom - screen.top };
    let seen_before = frames.lock().unwrap_or_else(PoisonError::into_inner).len();
    window.click(window.field);
    inject(&[OsInput::Text("changed".into())]).expect("text is injected");
    let field_reported = || {
        let frames = frames.lock().unwrap_or_else(PoisonError::into_inner);
        frames[seen_before..].iter().flat_map(|(_, _, changed)| changed).any(|rect| rect.clipped_to(field_on_screen).is_some())
    };
    assert!(eventually(field_reported), "the field's change was not among the changed rectangles");
    drop(capture);
}

#[test]
#[ignore = "needs a Windows desktop; see the module documentation"]
fn the_start_menu_lists_notepad() {
    require_disposable_machine();
    let apps = super::apps::on_shell_thread(super::apps::installed_apps).expect("the Apps folder can be listed");
    let names: Vec<&str> = apps.iter().map(|app| app.name.as_str()).collect();
    assert!(super::app_names::best_app("notepad", names.iter().copied()).is_some(), "apps: {names:?}");
}
