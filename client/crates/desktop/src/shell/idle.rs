//! The app with every window closed: it keeps running for notifications, devices and the shortcut, but leaves the
//! Dock (Mac) and gives memory back to the system: freed windows' memory returns to the allocator, and the allocator
//! (Mac) or the working set (Windows) is trimmed. Nothing here runs on a timer, so a closed app draws no CPU.

use gpui::App;

/// Watches for the last window to close.
pub fn install(cx: &mut App) {
    cx.on_window_closed(|cx, _| {
        if cx.windows().is_empty() {
            all_windows_closed(cx);
        }
    })
    .detach();
}

/// Closes every window after `delay`, the same way the person closing them would.
pub fn close_windows_after(delay: std::time::Duration, cx: &mut App) {
    cx.spawn(async move |cx: &mut gpui::AsyncApp| {
        cx.background_executor().timer(delay).await;
        cx.update(|cx| {
            for window in cx.windows() {
                window.update(cx, |_, window, _| window.remove_window()).ok();
            }
        });
    })
    .detach();
}

/// Call before opening a window: the app comes back to the Dock and to the front.
pub fn showing_window(cx: &mut App) {
    #[cfg(target_os = "macos")]
    set_dock_presence(true, cx);
    #[cfg(not(target_os = "macos"))]
    cx.activate(true);
}

/// Shows or hides the app in the Dock. AppKit lays the app's windows out again while the policy changes and tells
/// gpui about new sizes right then; inside gpui's update those reports were refused ("already borrowed") and a window
/// kept a layout for a size it no longer had. So the switch happens on the next turn, when gpui holds nothing.
#[cfg(target_os = "macos")]
fn set_dock_presence(in_dock: bool, cx: &mut App) {
    use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};
    cx.spawn(async move |_: &mut gpui::AsyncApp| {
        let Some(main_thread) = objc2::MainThreadMarker::new() else { return };
        let policy = if in_dock { NSApplicationActivationPolicy::Regular } else { NSApplicationActivationPolicy::Accessory };
        let app = NSApplication::sharedApplication(main_thread);
        app.setActivationPolicy(policy);
        if in_dock {
            #[allow(deprecated, reason = "NSApplication.activate() needs macOS 14; the app supports 13")]
            app.activateIgnoringOtherApps(true);
        }
    })
    .detach();
}

fn all_windows_closed(cx: &mut App) {
    #[cfg(target_os = "macos")]
    set_dock_presence(false, cx);
    // Windows are released after this callback; trim once that memory is back with the allocator.
    cx.spawn(async |_: &mut gpui::AsyncApp| release_memory()).detach();
}

#[cfg(target_os = "macos")]
fn release_memory() {
    unsafe extern "C" {
        /// libmalloc: returns free pages of every zone (`zone` null) to the system; `goal` 0 means as much as possible.
        fn malloc_zone_pressure_relief(zone: *mut std::ffi::c_void, goal: usize) -> usize;
    }
    // SAFETY: a null zone asks libmalloc to relieve all zones; nothing is freed that is still in use.
    let released = unsafe { malloc_zone_pressure_relief(std::ptr::null_mut(), 0) };
    log::info!("gave {} KiB back to the system", released / 1024);
}

#[cfg(windows)]
fn release_memory() {
    use windows_sys::Win32::System::{ProcessStatus::EmptyWorkingSet, Threading::GetCurrentProcess};
    // SAFETY: the pseudo handle of this process; pages leave the working set and come back on use.
    if unsafe { EmptyWorkingSet(GetCurrentProcess()) } == 0 {
        log::error!("trimming the working set failed: {}", std::io::Error::last_os_error());
    }
}
