//! Windows draws the title bar itself, light or dark after the system's setting, and gpui 0.3 sets it only from
//! that setting. With the app's theme chosen in Settings, this module sets every window's title bar to the app's
//! light or dark (`DWMWA_USE_IMMERSIVE_DARK_MODE`) when the window opens and whenever the appearance changes.

use gpui::{App, Window};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows_sys::{
    Win32::{
        Foundation::{E_INVALIDARG, HWND},
        Graphics::Dwm::{DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute},
    },
    core::BOOL,
};

use crate::theme::Mode;

/// Sets the title bar of every window opened from now on, as it opens.
pub fn install(cx: &mut App) {
    // Every window of the app with a title bar of its own has gpui-component's Root as its root view.
    cx.observe_new::<gpui_component::Root>(|_, window, cx| {
        if let Some(window) = window {
            set(window, super::settings::current_mode(cx));
        }
    })
    .detach();
}

/// Sets the title bar of every open window to `mode`, on the next turn of the event loop: the caller may be inside
/// one of the windows (an appearance observer), which cannot be updated from there, and when the system's appearance
/// changes gpui sets the title bar after notifying the observers.
pub fn follow(mode: Mode, cx: &mut App) {
    cx.spawn(async move |cx: &mut gpui::AsyncApp| {
        cx.update(|cx| {
            for window in cx.windows() {
                window.update(cx, |_, window, _| set(window, mode)).ok();
            }
        });
    })
    .detach();
}

fn set(window: &Window, mode: Mode) {
    let Some(hwnd) = hwnd_of(window) else { return };
    let dark = BOOL::from(mode == Mode::Dark);
    // SAFETY: `hwnd` is the window's own handle, alive while `window` is borrowed; the value is a BOOL of the size given.
    let result = unsafe {
        DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE as u32, (&dark as *const BOOL).cast(), size_of::<BOOL>() as u32)
    };
    match result {
        0.. => {}
        // Windows 10 before version 20H1 does not know the attribute; its title bars stay as the system draws them.
        E_INVALIDARG => log::debug!("this Windows cannot draw a dark title bar"),
        error => log::error!("setting the title bar's appearance failed with {error:#x}"),
    }
}

fn hwnd_of(window: &Window) -> Option<HWND> {
    match HasWindowHandle::window_handle(window).ok()?.as_raw() {
        RawWindowHandle::Win32(handle) => Some(handle.hwnd.get() as HWND),
        _ => None,
    }
}
