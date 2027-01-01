//! What gpui does not offer for the overlay and the assistant bar: windows that stay out of screen captures, never
//! take the keyboard from the app being operated, let clicks through, and hide without closing.
/// How an overlay window treats the mouse.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Clicks {
    /// Every click reaches the window below (the frames of `show`).
    PassThrough,
    /// The window's own buttons take clicks (indicator, questions).
    Taken,
}

pub use imp::{give_keyboard_back, make_overlay, set_shown, unplaced, window_number};
/// For the overlay live test, which reads window frames itself.
#[cfg(all(target_os = "macos", debug_assertions))]
pub use imp::{CgPoint, CgRect};

#[cfg(target_os = "macos")]
mod imp {
    use gpui::{Bounds, Pixels, Window};
    use objc2::encode::{Encode, Encoding};
    use objc2::runtime::{AnyObject, Bool};
    use objc2::{class, msg_send};
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    use super::Clicks;

    /// `NSWindowStyleMaskNonactivatingPanel` without `Titled`: a borderless panel, which AppKit never pushes below the
    /// menu bar.
    const BORDERLESS_PANEL: usize = 1 << 7;

    /// CGPoint, and CGSize, which has the same layout.
    #[repr(C)]
    #[derive(Clone, Copy, Debug)]
    pub struct CgPoint {
        pub x: f64,
        pub y: f64,
    }

    // SAFETY: the layout of CGPoint / NSPoint: two doubles.
    unsafe impl Encode for CgPoint {
        const ENCODING: Encoding = Encoding::Struct("CGPoint", &[f64::ENCODING, f64::ENCODING]);
    }

    #[repr(C)]
    #[derive(Clone, Copy, Debug)]
    pub struct CgRect {
        pub origin: CgPoint,
        pub size: CgPoint,
    }

    // SAFETY: the layout of CGRect / NSRect: an origin and a size of two doubles each.
    unsafe impl Encode for CgRect {
        const ENCODING: Encoding =
            Encoding::Struct("CGRect", &[CgPoint::ENCODING, Encoding::Struct("CGSize", &[f64::ENCODING, f64::ENCODING])]);
    }

    /// An overlay window to be moved to its place on the display.
    pub struct Unplaced {
        ns_window: *mut AnyObject,
        bounds: Bounds<Pixels>,
    }

    /// The overlay window `window`, to be moved to `bounds` (window pixels from the primary display's top left) with
    /// [`Unplaced::place`].
    pub fn unplaced(window: &Window, bounds: Bounds<Pixels>) -> Option<Unplaced> {
        Some(Unplaced { ns_window: ns_window(window)?, bounds })
    }

    impl Unplaced {
        /// Call it outside gpui's update of the window: gpui hears of the new frame only while nothing holds the window.
        pub fn place(self) {
            let at = |v: Pixels| f64::from(f32::from(v));
            // SAFETY: getters on NSScreen and a setter on a live window, on the main thread.
            unsafe {
                let screens: *mut AnyObject = msg_send![class!(NSScreen), screens];
                let primary: *mut AnyObject = msg_send![screens, firstObject];
                if primary.is_null() {
                    return;
                }
                // Cocoa counts from the primary display's bottom.
                let screen: CgRect = msg_send![primary, frame];
                let (width, height) = (at(self.bounds.size.width), at(self.bounds.size.height));
                let origin = CgPoint { x: at(self.bounds.origin.x), y: screen.size.y - at(self.bounds.origin.y) - height };
                let frame = CgRect { origin, size: CgPoint { x: width, y: height } };
                let _: () = msg_send![self.ns_window, setFrame: frame, display: Bool::YES];
            }
        }
    }

    /// `NSWindowSharingNone`: left out of the legacy capture APIs; ScreenCaptureKit leaves the window out through
    /// `Overlay::excluded_windows`.
    const SHARING_NONE: usize = 0;

    fn ns_window(window: &Window) -> Option<*mut AnyObject> {
        let handle = HasWindowHandle::window_handle(window).ok()?;
        let RawWindowHandle::AppKit(appkit) = handle.as_raw() else { return None };
        let view = appkit.ns_view.as_ptr().cast::<AnyObject>();
        // SAFETY: gpui's window handle holds a live NSView on the main thread, where this runs.
        let ns_window: *mut AnyObject = unsafe { msg_send![view, window] };
        (!ns_window.is_null()).then_some(ns_window)
    }

    /// Configures a gpui pop-up panel (non-activating, above other windows, on every space) as an overlay window.
    pub fn make_overlay(window: &Window, clicks: Clicks) {
        let Some(ns_window) = ns_window(window) else { return };
        let ignores = Bool::new(clicks == Clicks::PassThrough);
        // SAFETY: plain NSWindow/NSPanel setters on a live window, on the main thread.
        unsafe {
            let _: () = msg_send![ns_window, setSharingType: SHARING_NONE];
            let _: () = msg_send![ns_window, setIgnoresMouseEvents: ignores];
            // A panel hides when its app is not active, and the app being operated is the active one.
            let _: () = msg_send![ns_window, setHidesOnDeactivate: Bool::NO];
            let _: () = msg_send![ns_window, setCanHide: Bool::NO];
            // Clicking a button must not make the panel the key window, which would take the keyboard.
            let _: () = msg_send![ns_window, setBecomesKeyOnlyIfNeeded: Bool::YES];
            // gpui's windows are titled, and AppKit keeps a titled window below the menu bar: the frames of `show` must
            // cover the whole display. Click-through, they never block the menu bar.
            if clicks == Clicks::PassThrough {
                let _: () = msg_send![ns_window, setStyleMask: BORDERLESS_PANEL];
            }
        }
    }

    pub fn set_shown(window: &Window, shown: bool) {
        let Some(ns_window) = ns_window(window) else { return };
        // SAFETY: ordering a live window in or out, on the main thread; never makes it key.
        unsafe {
            if shown {
                let _: () = msg_send![ns_window, orderFrontRegardless];
            } else {
                let _: () = msg_send![ns_window, orderOut: std::ptr::null::<AnyObject>()];
            }
        }
    }

    /// The CGWindowID, which ScreenCaptureKit is told to leave out.
    pub fn window_number(window: &Window) -> Option<u32> {
        let ns_window = ns_window(window)?;
        // SAFETY: a getter on a live window.
        let number: isize = unsafe { msg_send![ns_window, windowNumber] };
        u32::try_from(number).ok()
    }

    /// The assistant bar stops being the key window, so typing goes to the app being operated again, and stays on
    /// the screen.
    pub fn give_keyboard_back(window: &Window) {
        set_shown(window, false);
        set_shown(window, true);
    }
}

#[cfg(windows)]
mod imp {
    use std::cell::Cell;

    use gpui::{Bounds, Pixels, Window};
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GWL_EXSTYLE, GetForegroundWindow, GetWindowInfo, GetWindowLongPtrW, LWA_ALPHA, MA_NOACTIVATE, HWND_TOPMOST, SW_HIDE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW,
        SWP_NOZORDER, SetForegroundWindow, SetLayeredWindowAttributes, SetWindowDisplayAffinity, SetWindowLongPtrW, SetWindowPos,
        ShowWindow, WDA_EXCLUDEFROMCAPTURE, WINDOWINFO, WM_MOUSEACTIVATE, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TRANSPARENT,
    };

    use super::Clicks;

    /// Names this module's subclass of an overlay window.
    const NO_ACTIVATION_SUBCLASS: usize = 1;

    /// Answers `WM_MOUSEACTIVATE` before gpui does: gpui activates every window it is asked about, which would give an
    /// overlay window the keyboard when it is clicked, despite `WS_EX_NOACTIVATE`. The click itself still arrives.
    unsafe extern "system" fn refuse_mouse_activation(hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM, _: usize, _: usize) -> LRESULT {
        if message == WM_MOUSEACTIVATE {
            return MA_NOACTIVATE as LRESULT;
        }
        // SAFETY: hands every other message on to the window's own procedure, as a subclass must.
        unsafe { DefSubclassProc(hwnd, message, wparam, lparam) }
    }

    thread_local! {
        /// The window that had the keyboard before the assistant bar took it.
        static BEFORE_BAR: Cell<HWND> = const { Cell::new(std::ptr::null_mut()) };
    }

    fn hwnd(window: &Window) -> Option<HWND> {
        let handle = HasWindowHandle::window_handle(window).ok()?;
        let RawWindowHandle::Win32(win32) = handle.as_raw() else { return None };
        Some(win32.hwnd.get() as HWND)
    }

    pub fn make_overlay(window: &Window, clicks: Clicks) {
        let Some(hwnd) = hwnd(window) else { return };
        let mut extra = WS_EX_NOACTIVATE;
        if clicks == Clicks::PassThrough {
            extra |= WS_EX_LAYERED | WS_EX_TRANSPARENT;
        }
        // SAFETY: style changes on a live top-level window owned by this thread.
        unsafe {
            if SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) == 0 {
                log::warn!("an overlay window could not be left out of screen captures");
            }
            let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, style | extra as isize);
            if SetWindowSubclass(hwnd, Some(refuse_mouse_activation), NO_ACTIVATION_SUBCLASS, 0) == 0 {
                log::warn!("a click on an overlay window may give it the keyboard");
            }
            if clicks == Clicks::PassThrough {
                SetLayeredWindowAttributes(hwnd, 0, 255, LWA_ALPHA);
            }
        }
    }

    /// A hidden window that still stands where Windows put it. gpui creates a hidden window at the system's default
    /// place and size and moves it to its bounds only when it shows the window itself, which overlay windows never
    /// let it do (`set_shown`).
    pub struct Unplaced {
        hwnd: HWND,
        scale: f32,
        bounds: Bounds<Pixels>,
    }

    /// The overlay window `window`, to be moved to `bounds` (window pixels on the display) with [`Unplaced::place`].
    pub fn unplaced(window: &Window, bounds: Bounds<Pixels>) -> Option<Unplaced> {
        Some(Unplaced { hwnd: hwnd(window)?, scale: window.scale_factor(), bounds })
    }

    /// The window's outer rectangle and its client area, on the screen in physical pixels.
    fn frame(hwnd: HWND) -> Option<WINDOWINFO> {
        let mut info = WINDOWINFO { cbSize: size_of::<WINDOWINFO>() as u32, ..Default::default() };
        // SAFETY: `info` is a valid WINDOWINFO with its size set; a stale handle only fails.
        (unsafe { GetWindowInfo(hwnd, &mut info) } != 0).then_some(info)
    }

    impl Unplaced {
        /// Moves the window so its client area, what gpui draws in, covers the bounds exactly: the outer rectangle
        /// that `SetWindowPos` takes includes the frame's invisible borders. Call it outside gpui's update of the
        /// window: gpui hears of the new size (`WM_SIZE`) only while nothing holds the window.
        pub fn place(self) {
            let Some(info) = frame(self.hwnd) else { return };
            let (outer, client) = (info.rcWindow, info.rcClient);
            let physical = |v: Pixels| (f32::from(v) * self.scale).round() as i32;
            let (left, top) = (client.left - outer.left, client.top - outer.top);
            let (right, bottom) = (outer.right - client.right, outer.bottom - client.bottom);
            let (x, y) = (physical(self.bounds.origin.x) - left, physical(self.bounds.origin.y) - top);
            let width = physical(self.bounds.size.width) + left + right;
            let height = physical(self.bounds.size.height) + top + bottom;
            // SAFETY: moving a live window owned by this thread, without activating it or changing its order.
            if unsafe { SetWindowPos(self.hwnd, std::ptr::null_mut(), x, y, width, height, SWP_NOZORDER | SWP_NOACTIVATE) } == 0 {
                log::warn!("an overlay window could not be put at {:?}", self.bounds);
            }
        }
    }

    pub fn set_shown(window: &Window, shown: bool) {
        let Some(hwnd) = hwnd(window) else { return };
        if !shown {
            // SAFETY: hiding a live window.
            unsafe { ShowWindow(hwnd, SW_HIDE) };
            return;
        }
        // Raised above every other always-on-top window each time it appears, without taking the keyboard.
        let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW;
        // SAFETY: showing a live window owned by this thread.
        if unsafe { SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, 0, 0, flags) } == 0 {
            log::warn!("an overlay window could not be raised");
        }
    }

    /// Windows leaves these windows out of captures by itself (`WDA_EXCLUDEFROMCAPTURE`).
    pub fn window_number(_: &Window) -> Option<u32> {
        None
    }

    /// Remembers the window that has the keyboard now, before the bar takes it.
    pub fn note_keyboard_owner() {
        // SAFETY: a plain query.
        let owner = unsafe { GetForegroundWindow() };
        BEFORE_BAR.with(|before| before.set(owner));
    }

    pub fn give_keyboard_back(_: &Window) {
        let owner = BEFORE_BAR.with(Cell::get);
        if !owner.is_null() {
            // SAFETY: this process has the foreground, so it may hand it on; a stale handle only fails.
            unsafe { SetForegroundWindow(owner) };
        }
    }
}

/// Remembers which window has the keyboard before the assistant bar opens (Windows hands it back to that one).
pub fn note_keyboard_owner() {
    #[cfg(windows)]
    imp::note_keyboard_owner();
}
