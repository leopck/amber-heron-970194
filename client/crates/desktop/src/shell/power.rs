//! Tells the client when notifications are worth reading now (an AgentHub window came to the front, the Mac woke
//! up) and when power is short (low-power mode, battery saver), so it can read them less often. Both only matter
//! while the server's device link is down; the client ignores them otherwise.

use gpui::{App, AsyncApp};

use super::Session;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(target_os = "macos"), expect(dead_code, reason = "only the Mac reports power changes to the app"))]
enum Moment {
    /// A window came to the front or the computer woke up.
    Returned,
    /// The power state changed.
    PowerChanged,
}

/// Watches the app's windows and, on the Mac, the wake-up and power-state notifications.
pub fn install(cx: &mut App) {
    let (sender, receiver) = async_channel::unbounded::<Moment>();
    // Windows reports wake-up and battery saver only to a window procedure; there the client reads notifications
    // every minute anyway, and the power state is read again whenever a window comes to the front.
    #[cfg(target_os = "macos")]
    platform::watch_system(sender.clone());
    // Every window of the app has gpui-component's Root as its root view.
    cx.observe_new::<gpui_component::Root>(move |_, window, cx| {
        let Some(window) = window else { return };
        let sender = sender.clone();
        cx.observe_window_activation(window, move |_, window, _| {
            if window.is_window_active() {
                let _ = sender.try_send(Moment::Returned);
            }
        })
        .detach();
    })
    .detach();
    cx.spawn(async move |cx: &mut AsyncApp| {
        while let Ok(moment) = receiver.recv().await {
            cx.update(|cx| tell_client(moment, cx));
        }
    })
    .detach();
}

/// Called once a client is signed in: it starts with the current power state.
pub fn signed_in(cx: &App) {
    if let Some(client) = Session::client(cx) {
        client.set_power_saving(platform::power_is_short());
    }
}

fn tell_client(moment: Moment, cx: &App) {
    let Some(client) = Session::client(cx) else { return };
    client.set_power_saving(platform::power_is_short());
    if moment == Moment::Returned {
        client.refresh_notifications();
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use std::{cell::RefCell, ptr::NonNull};

    use block2::RcBlock;
    use objc2::{rc::Retained, runtime::ProtocolObject};
    use objc2_app_kit::{NSWorkspace, NSWorkspaceDidWakeNotification};
    use objc2_foundation::{
        NSNotification, NSNotificationCenter, NSNotificationName, NSObjectProtocol, NSProcessInfo,
        NSProcessInfoPowerStateDidChangeNotification,
    };

    use super::Moment;

    thread_local! {
        /// The centers keep observers only while these tokens live.
        static OBSERVERS: RefCell<Vec<Retained<ProtocolObject<dyn NSObjectProtocol>>>> = const { RefCell::new(Vec::new()) };
    }

    /// Low-power mode, which needs no permission to read.
    pub fn power_is_short() -> bool {
        NSProcessInfo::processInfo().isLowPowerModeEnabled()
    }

    pub fn watch_system(sender: async_channel::Sender<Moment>) {
        // SAFETY: the notification constants are immutable statics of Foundation and AppKit.
        let (wake, power) = unsafe { (NSWorkspaceDidWakeNotification, NSProcessInfoPowerStateDidChangeNotification) };
        observe(&NSWorkspace::sharedWorkspace().notificationCenter(), wake, Moment::Returned, sender.clone());
        observe(&NSNotificationCenter::defaultCenter(), power, Moment::PowerChanged, sender);
    }

    fn observe(center: &NSNotificationCenter, name: &NSNotificationName, moment: Moment, sender: async_channel::Sender<Moment>) {
        let block = RcBlock::new(move |_: NonNull<NSNotification>| {
            let _ = sender.try_send(moment);
        });
        // SAFETY: no queue means the block runs on the posting thread; it only sends into a thread-safe channel.
        let token = unsafe { center.addObserverForName_object_queue_usingBlock(Some(name), None, None, &block) };
        OBSERVERS.with(|observers| observers.borrow_mut().push(token));
    }
}

#[cfg(windows)]
mod platform {
    use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};

    /// `SystemStatusFlag` of SYSTEM_POWER_STATUS: 1 while battery saver is on.
    const BATTERY_SAVER_ON: u8 = 1;

    /// Battery saver, read when a window comes to the front; Windows needs no permission for it.
    pub fn power_is_short() -> bool {
        let mut status = SYSTEM_POWER_STATUS::default();
        // SAFETY: `status` is a valid, writable SYSTEM_POWER_STATUS.
        unsafe { GetSystemPowerStatus(&mut status) != 0 && status.SystemStatusFlag == BATTERY_SAVER_ON }
    }
}
