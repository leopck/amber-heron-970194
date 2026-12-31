//! What the overlay live test asks the system: which window a click at a point would reach, and a real click or key
//! press as if from the person. Points are in gpui's display coordinates (top left of the primary display, window
//! pixels); `scale` is the display's pixels per window pixel.

/// A window as the system names it.
pub type WindowId = isize;

/// The window a click at `at` would reach.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TopWindow {
    pub id: WindowId,
    /// It belongs to this app.
    pub own: bool,
}

pub use imp::{click, press_escape, press_key, top_window_at, window_id};

#[cfg(target_os = "macos")]
mod imp {
    use std::ffi::c_void;

    use gpui::{Pixels, Point, Window};
    use objc2::encode::{Encode, Encoding};
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send};

    use super::{TopWindow, WindowId};
    use crate::devices::native;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CgPoint {
        x: f64,
        y: f64,
    }

    // SAFETY: the layout of CGPoint / NSPoint: two doubles.
    unsafe impl Encode for CgPoint {
        const ENCODING: Encoding = Encoding::Struct("CGPoint", &[f64::ENCODING, f64::ENCODING]);
    }

    const LEFT_MOUSE_DOWN: u32 = 1;
    const LEFT_MOUSE_UP: u32 = 2;
    const MOUSE_MOVED: u32 = 5;
    const LEFT_BUTTON: u32 = 0;
    const HID_EVENT_TAP: u32 = 0;
    /// kVK_ANSI_K and kVK_Escape.
    const K_KEY: u16 = 0x28;
    const ESCAPE_KEY: u16 = 0x35;

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGEventCreateMouseEvent(source: *const c_void, kind: u32, at: CgPoint, button: u32) -> *mut c_void;
        fn CGEventCreateKeyboardEvent(source: *const c_void, key: u16, down: bool) -> *mut c_void;
        fn CGEventPost(tap: u32, event: *mut c_void);
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFRelease(object: *const c_void);
    }

    pub fn window_id(window: &Window) -> Option<WindowId> {
        native::window_number(window).map(|number| number as WindowId)
    }

    /// `primary_height` is the primary display's height in window pixels: Cocoa counts from its bottom.
    pub fn top_window_at(at: Point<Pixels>, primary_height: Pixels, _scale: f32) -> Option<TopWindow> {
        let cocoa = CgPoint { x: f64::from(f32::from(at.x)), y: f64::from(f32::from(primary_height - at.y)) };
        // SAFETY: class methods of NSWindow and NSApplication, on the main thread.
        unsafe {
            let number: isize = msg_send![class!(NSWindow), windowNumberAtPoint: cocoa, belowWindowWithWindowNumber: 0isize];
            if number <= 0 {
                return None;
            }
            let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
            let own: *mut AnyObject = msg_send![app, windowWithWindowNumber: number];
            Some(TopWindow { id: number, own: !own.is_null() })
        }
    }

    fn post(event: *mut c_void) {
        if event.is_null() {
            return;
        }
        // SAFETY: a CGEvent this function owns, posted and released once.
        unsafe {
            CGEventPost(HID_EVENT_TAP, event);
            CFRelease(event);
        }
    }

    pub fn click(at: Point<Pixels>, _scale: f32) {
        let point = CgPoint { x: f64::from(f32::from(at.x)), y: f64::from(f32::from(at.y)) };
        for kind in [MOUSE_MOVED, LEFT_MOUSE_DOWN, LEFT_MOUSE_UP] {
            // SAFETY: creating an event from plain values.
            post(unsafe { CGEventCreateMouseEvent(std::ptr::null(), kind, point, LEFT_BUTTON) });
        }
    }

    fn press(key: u16) {
        for down in [true, false] {
            // SAFETY: creating an event from plain values.
            post(unsafe { CGEventCreateKeyboardEvent(std::ptr::null(), key, down) });
        }
    }

    pub fn press_key() {
        press(K_KEY);
    }

    pub fn press_escape() {
        press(ESCAPE_KEY);
    }
}

#[cfg(windows)]
mod imp {
    use gpui::{Pixels, Point, Window};
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::System::Threading::GetCurrentProcessId;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYEVENTF_KEYUP, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEINPUT, SendInput,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{GA_ROOT, GetAncestor, GetWindowThreadProcessId, SetCursorPos, WindowFromPoint};

    use super::{TopWindow, WindowId};

    const K_KEY: u16 = b'K' as u16;
    const ESCAPE_KEY: u16 = 0x1b;

    pub fn window_id(window: &Window) -> Option<WindowId> {
        let handle = HasWindowHandle::window_handle(window).ok()?;
        let RawWindowHandle::Win32(win32) = handle.as_raw() else { return None };
        Some(win32.hwnd.get())
    }

    fn physical(at: Point<Pixels>, scale: f32) -> POINT {
        POINT { x: (f32::from(at.x) * scale).round() as i32, y: (f32::from(at.y) * scale).round() as i32 }
    }

    pub fn top_window_at(at: Point<Pixels>, _primary_height: Pixels, scale: f32) -> Option<TopWindow> {
        // SAFETY: plain queries; a stale handle only fails.
        unsafe {
            let hit = WindowFromPoint(physical(at, scale));
            if hit.is_null() {
                return None;
            }
            let root = GetAncestor(hit, GA_ROOT);
            let mut process = 0u32;
            GetWindowThreadProcessId(root, &mut process);
            Some(TopWindow { id: root as WindowId, own: process == GetCurrentProcessId() })
        }
    }

    fn send(inputs: &[INPUT]) {
        // SAFETY: a slice of initialised INPUTs and their size.
        let sent = unsafe { SendInput(inputs.len() as u32, inputs.as_ptr(), size_of::<INPUT>() as i32) };
        if sent as usize != inputs.len() {
            log::warn!("SendInput took {sent} of {} events", inputs.len());
        }
    }

    pub fn click(at: Point<Pixels>, scale: f32) {
        let point = physical(at, scale);
        // SAFETY: moves the pointer; fails only without a desktop.
        unsafe { SetCursorPos(point.x, point.y) };
        let button = |flags| INPUT { r#type: INPUT_MOUSE, Anonymous: INPUT_0 { mi: MOUSEINPUT { dwFlags: flags, ..Default::default() } } };
        send(&[button(MOUSEEVENTF_LEFTDOWN), button(MOUSEEVENTF_LEFTUP)]);
    }

    fn press(key: u16) {
        let input =
            |flags| INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: key, dwFlags: flags, ..Default::default() } } };
        send(&[input(0), input(KEYEVENTF_KEYUP)]);
    }

    pub fn press_key() {
        press(K_KEY);
    }

    pub fn press_escape() {
        press(ESCAPE_KEY);
    }
}

/// The letter [`press_key`] types, as gpui names its key.
pub const PRESSED_KEY: &str = "k";
