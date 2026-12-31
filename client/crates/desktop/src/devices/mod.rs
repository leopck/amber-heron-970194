//! Devices (docs/DEVICES.md) in the Mac and Windows app: the Devices page, other devices' screens in windows of
//! their own, this computer shown and controlled with an overlay that keeps the person informed and in charge, and
//! the live assistant bar.
//!
//! The shell calls [`init`] once a signed-in core `Client` exists (again after each new sign-in) and hands core's
//! events to [`on_event`] on the UI thread.
pub mod assistant;
pub mod bench;
pub mod console;
#[cfg(test)]
mod e2e;
pub mod hosting;
pub mod list;
#[cfg(debug_assertions)]
pub mod live_test;
mod native;
pub mod page;
pub mod pictures;
pub mod screen;
pub mod shortcut;
pub mod state;
pub mod widgets;

use std::rc::Rc;
use std::sync::Arc;

use agenthub_core::{Client, Event};
use agenthub_device::DesktopHost;
use gpui::{App, AppContext, Entity, Global};

use crate::app::shell::DevicesHooks;
use hosting::windows::WindowNumbers;
use hosting::{DesktopOverlay, OverlayState};
pub use list::NameError;
use state::{DevicesState, HostState};

/// This computer as the person's other devices see it. The shell keeps it with its preferences.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceSettings {
    /// Stable for the installation; never changed here.
    pub id: String,
    pub name: String,
    pub allow_control: bool,
    pub allow_agents: bool,
}

/// Saves changed settings; called on the UI thread.
pub type Persist = Rc<dyn Fn(&DeviceSettings, &mut App)>;

/// The overlay's windows and their state, made once for the life of the app.
struct OverlayWindows {
    state: Entity<OverlayState>,
    numbers: WindowNumbers,
    /// Opens the windows once a display appears, when there was none at start.
    _display_watch: Option<gpui::Subscription>,
}

impl Global for OverlayWindows {}

/// The devices part of the current sign-in.
struct Devices {
    state: Entity<DevicesState>,
}

impl Global for Devices {}

/// Sets up the devices part for a signed-in `client`, replacing the one of an earlier sign-in.
pub fn init(client: Client, settings: DeviceSettings, persist: Persist, cx: &mut App) {
    end_current(cx);
    let (overlay, numbers) = overlay_windows(cx);
    let (desktop_overlay, requests) = DesktopOverlay::new(client.agent_stopper(), numbers);
    let host = match DesktopHost::new(Arc::new(desktop_overlay)) {
        Ok(host) => {
            let host = Arc::new(host);
            client.set_host(Some(host.clone()));
            HostState::Ready(host)
        }
        Err(e) => {
            log::error!("this computer cannot be shown or controlled: {e}");
            HostState::Failed(e.to_string().into())
        }
    };
    let state = cx.new(|cx| DevicesState::new(client, settings, persist, host, overlay, cx));
    state.update(cx, |state, cx| {
        state.watch_permissions(cx);
        state.watch_console(cx);
    });
    reserve_assistant_shortcut(cx);
    hosting::forward_requests(requests, state.downgrade(), cx);
    cx.set_global(Devices { state });
    DevicesHooks {
        page: Rc::new(|window, cx| {
            let state = cx.global::<Devices>().state.clone();
            page::build(state, window, cx)
        }),
        toggle_assistant: Rc::new(|cx| {
            if let Some(state) = current(cx) {
                assistant::bar::toggle(&state, cx);
            }
        }),
    }
    .register(cx);
}

/// Core's events, on the UI thread; events that are not about devices are ignored.
pub fn on_event(event: &Event, cx: &mut App) {
    if let Some(state) = current(cx) {
        state.update(cx, |state, cx| state.on_event(event, cx));
    }
}

/// The tray's "Stop sharing", the indicator's Stop and Esc twice: every agent stops and must ask again, and every
/// viewer's session ends.
pub fn stop_everything(cx: &mut App) {
    if let Some(state) = current(cx) {
        state.update(cx, |state, cx| state.stop_everything(cx));
    }
}

/// Renames this computer for the person's other devices at once, and saves the name.
pub fn rename_this_device(name: &str, cx: &mut App) -> Result<(), NameError> {
    match current(cx) {
        Some(state) => state.update(cx, |state, cx| state.rename(name, cx)),
        None => list::valid_name(name).map(drop),
    }
}

/// The assistant shortcut's row (current shortcut, Change, recording), for the Settings page.
pub fn shortcut_setting(window: &mut gpui::Window, cx: &mut App) -> gpui::AnyView {
    shortcut::setting(window, cx)
}

/// Tells this computer's host the assistant's current shortcut; call again after it changed.
pub fn reserve_assistant_shortcut(cx: &mut App) {
    let shortcut = crate::app::shortcut::current(cx).map(|hotkey| hotkey.into_string());
    if let (Some(state), Some(shortcut)) = (current(cx), shortcut) {
        state.read(cx).reserve_assistant_shortcut(&shortcut);
    }
}

fn current(cx: &App) -> Option<Entity<DevicesState>> {
    cx.try_global::<Devices>().map(|d| d.state.clone())
}

/// Ends the devices part of the previous sign-in: its windows close and its client stops answering as this computer.
fn end_current(cx: &mut App) {
    let Some(old) = current(cx) else { return };
    old.update(cx, |state, cx| {
        state.client.set_host(None);
        state.close_windows(cx);
        // Its overlay requests are no longer read: a question left open could not be answered.
        state.overlay.update(cx, |overlay, cx| overlay.clear(cx));
    });
    cx.remove_global::<Devices>();
}

/// Opens the overlay's windows at the first display change that brings a display.
fn open_when_a_display_appears(state: Entity<OverlayState>, numbers: WindowNumbers, cx: &mut App) -> gpui::Subscription {
    let opened = Rc::new(std::cell::Cell::new(false));
    cx.observe_displays(move |_, cx| {
        if !opened.get() && hosting::windows::open(&state, &numbers, Arc::new(stop_everything), cx).is_ok() {
            opened.set(true);
        }
    })
}

/// The overlay's state and window numbers, opening its windows the first time.
fn overlay_windows(cx: &mut App) -> (Entity<OverlayState>, WindowNumbers) {
    if !cx.has_global::<OverlayWindows>() {
        let state = cx.new(|_| OverlayState::default());
        let numbers: WindowNumbers = Arc::default();
        let display_watch = match hosting::windows::open(&state, &numbers, Arc::new(stop_everything), cx) {
            Ok(()) => None,
            Err(e) => {
                log::error!("{e}: nothing may watch or use this computer until one appears");
                Some(open_when_a_display_appears(state.clone(), numbers.clone(), cx))
            }
        };
        cx.set_global(OverlayWindows { state, numbers, _display_watch: display_watch });
    }
    let windows = cx.global::<OverlayWindows>();
    (windows.state.clone(), windows.numbers.clone())
}
