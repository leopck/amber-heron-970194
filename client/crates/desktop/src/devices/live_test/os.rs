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

pub use imp::{click, press_escape, press_key, system_bounds, top_window_at, window_id};

#[cfg(target_os = "macos")]
mod imp {
    use std::ffi::c_void;

    use gpui::{Bounds, Pixels, Point, Window, point, px, size};
    use objc2::encode::{Encode, Encoding};
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send};
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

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

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CgRect {
        origin: CgPoint,
        size: CgPoint,
    }

    // SAFETY: the layout of CGRect / NSRect: an origin and a size of two doubles each.
    unsafe impl Encode for CgRect {
        const ENCODING: Encoding = Encoding::Struct("CGRect", &[CgPoint::ENCODING, Encoding::Struct("CGSize", &[f64::ENCODING, f64::ENCODING])]);
    }

    /// The window's content area on the screen as AppKit reports it, in window pixels from the primary display's top
    /// left (Cocoa counts from its bottom, `primary_height` up).
    pub fn system_bounds(window: &Window, primary_height: Pixels) -> Option<Bounds<Pixels>> {
        let handle = HasWindowHandle::window_handle(window).ok()?;
        let RawWindowHandle::AppKit(appkit) = handle.as_raw() else { return None };
        let view = appkit.ns_view.as_ptr().cast::<AnyObject>();
        // SAFETY: getters on gpui's live view and its window, on the main thread.
        let content: CgRect = unsafe {
            let ns_window: *mut AnyObject = msg_send![view, window];
            if ns_window.is_null() {
                return None;
            }
            let frame: CgRect = msg_send![ns_window, frame];
            msg_send![ns_window, contentRectForFrameRect: frame]
        };
        let (x, y, w, h) = (content.origin.x as f32, content.origin.y as f32, content.size.x as f32, content.size.y as f32);
        Some(Bounds { origin: point(px(x), primary_height - px(y + h)), size: size(px(w), px(h)) })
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
    use gpui::{Bounds, Pixels, Point, Window, point, px, size};
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::System::Threading::GetCurrentProcessId;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYEVENTF_KEYUP, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEINPUT, SendInput,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GA_ROOT, GetAncestor, GetWindowInfo, GetWindowThreadProcessId, SetCursorPos, WINDOWINFO, WindowFromPoint,
    };

    use super::{TopWindow, WindowId};

    const K_KEY: u16 = b'K' as u16;
    const ESCAPE_KEY: u16 = 0x1b;

    pub fn window_id(window: &Window) -> Option<WindowId> {
        let handle = HasWindowHandle::window_handle(window).ok()?;
        let RawWindowHandle::Win32(win32) = handle.as_raw() else { return None };
        Some(win32.hwnd.get())
    }

    /// The window's client area on the screen as Windows reports it (`GetWindowInfo`), in window pixels.
    pub fn system_bounds(window: &Window, _primary_height: Pixels) -> Option<Bounds<Pixels>> {
        let hwnd = window_id(window)? as windows_sys::Win32::Foundation::HWND;
        let mut info = WINDOWINFO { cbSize: size_of::<WINDOWINFO>() as u32, ..Default::default() };
        // SAFETY: `info` is a valid WINDOWINFO with its size set; a stale handle only fails.
        if unsafe { GetWindowInfo(hwnd, &mut info) } == 0 {
            return None;
        }
        let (client, scale) = (info.rcClient, window.scale_factor());
        let logical = |v: i32| px(v as f32 / scale);
        Some(Bounds {
            origin: point(logical(client.left), logical(client.top)),
            size: size(logical(client.right - client.left), logical(client.bottom - client.top)),
        })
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
