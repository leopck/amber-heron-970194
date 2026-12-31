//! The devices part of the app while signed in: this computer's settings and host, the person's devices, the open
//! remote screens and the live assistant. Core's events reach it through [`DevicesState::on_event`].
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

use agenthub_core::api::Device;
use agenthub_core::{AssistEvent, Client, ConnectionState, Event, SessionEvent, SessionInfo, SessionKind};
use agenthub_device::{DesktopHost, KeyCombo, Permission, Permissions};
use gpui::{App, AppContext, Context, Entity, SharedString, Subscription, Task, WeakEntity, WindowHandle};

use super::assistant::AssistantState;
use super::console::{self, Console};
use super::hosting::{OverlayRequest, OverlayState, STOPPED_NOTICE, stopped_notice};
use super::list::{NameError, valid_name};
use super::screen::{self, RemoteScreenView};
use super::{DeviceSettings, Persist};

/// What the Devices page needs of this computer's host: what the system allows now, and asking for more. Reading
/// never prompts; asking shows the system's prompt or settings, so only a click of the person may lead to it.
pub trait ThisComputer: Send + Sync {
    fn permissions(&self) -> Permissions;
    fn request_permission(&self, permission: Permission);
    /// AgentHub's own shortcuts, which agents and viewers can never press here.
    fn reserve_shortcuts(&self, shortcuts: &[KeyCombo]);
}

impl ThisComputer for DesktopHost {
    fn permissions(&self) -> Permissions {
        DesktopHost::permissions(self)
    }

    fn request_permission(&self, permission: Permission) {
        DesktopHost::request_permission(self, permission);
    }

    fn reserve_shortcuts(&self, shortcuts: &[KeyCombo]) {
        self.set_reserved_shortcuts(shortcuts);
    }
}

/// What the Devices page and the assistant bar say while the server refuses the device link
/// (`ConnectionState::Unavailable`, for example a server from before devices).
pub const NO_DEVICE_LINK: &str = "This AgentHub server does not offer devices yet, so your devices cannot be watched or controlled and the \
     assistant cannot work on them. The chat works as usual. AgentHub asks the server again every few minutes, and all of this appears \
     by itself once it offers devices.";

/// How the device crate's host came up: it fails on Windows when the system lacks what capture needs.
pub enum HostState {
    Ready(Arc<dyn ThisComputer>),
    Failed(SharedString),
}

pub struct DevicesState {
    pub client: Client,
    pub settings: DeviceSettings,
    persist: Persist,
    pub devices: Vec<Device>,
    pub connection: ConnectionState,
    /// The server's master switch (`DEVICE_CONTROL`): off, it refuses sessions, agents and the assistant.
    pub server_allows_control: bool,
    pub host: HostState,
    pub permissions: Option<Permissions>,
    pub hosting: Vec<SessionInfo>,
    pub overlay: Entity<OverlayState>,
    pub assistant: Entity<AssistantState>,
    /// The last thing that went wrong on the Devices page.
    pub problem: Option<SharedString>,
    screens: HashMap<u32, WeakEntity<RemoteScreenView>>,
    windows: Vec<WindowHandle<RemoteScreenView>>,
    _permission_check: Option<Task<()>>,
    /// Who has this computer's screen, as last read.
    pub console: Console,
    /// Why nothing may watch or use this computer now, as last told to core; `None` when it may.
    pub hosting_block: Option<&'static str>,
    _console_check: Option<Task<()>>,
    _overlay_watch: Subscription,
}

impl DevicesState {
    pub fn new(
        client: Client,
        settings: DeviceSettings,
        persist: Persist,
        host: HostState,
        overlay: Entity<OverlayState>,
        cx: &mut Context<Self>,
    ) -> Self {
        let devices = client.known_devices();
        let assistant = cx.new(|_| AssistantState::new(client.clone()));
        let server_allows_control = client.server_allows_device_control();
        let overlay_watch = cx.observe(&overlay, |this: &mut Self, _, cx| this.update_hosting_block(cx));
        Self {
            client,
            settings,
            persist,
            devices,
            connection: ConnectionState::Connecting,
            server_allows_control,
            host,
            permissions: None,
            hosting: Vec::new(),
            overlay,
            assistant,
            problem: None,
            screens: HashMap::new(),
            windows: Vec::new(),
            _permission_check: None,
            console: Console::Ours,
            hosting_block: None,
            _console_check: None,
            _overlay_watch: overlay_watch,
        }
    }

    pub fn on_event(&mut self, event: &Event, cx: &mut Context<Self>) {
        match event {
            Event::Devices(devices) => self.devices = devices.clone(),
            Event::Connection(state) => {
                self.connection = state.clone();
                self.server_allows_control = self.client.server_allows_device_control();
            }
            Event::Session(SessionEvent::Hosting(sessions)) => {
                self.hosting = sessions.clone();
                if self.under_control() {
                    // Typing in the bar could then come from the agent or the viewer, not the person.
                    self.assistant.update(cx, |assistant, cx| assistant.close_bar(cx));
                }
            }
            Event::Session(SessionEvent::Picture { session } | SessionEvent::Resized { session, .. }) => {
                self.picture_arrived(*session, cx);
                return;
            }
            Event::Session(SessionEvent::Closed { session, reason }) => self.screen_closed(*session, reason.clone().into(), cx),
            Event::Assist { assist, event } => {
                self.assist_event(assist, event.clone(), cx);
                return;
            }
            _ => return,
        }
        cx.notify();
    }

    /// The server offers the device link, or has not refused it: false while it refuses it, when nothing that needs
    /// the link (sessions, agents, the assistant) can work.
    pub fn server_offers_devices(&self) -> bool {
        !matches!(self.connection, ConnectionState::Unavailable { .. })
    }

    /// Another device or an agent may use this computer's mouse and keyboard now.
    pub fn under_control(&self) -> bool {
        self.hosting.iter().any(|s| matches!(s.kind, SessionKind::Control | SessionKind::Agent))
    }

    fn picture_arrived(&mut self, session: u32, cx: &mut Context<Self>) {
        let arrived = Instant::now();
        if let Some(view) = self.screens.get(&session).and_then(WeakEntity::upgrade) {
            view.update(cx, |view, cx| view.picture_arrived(arrived, cx));
        }
    }

    fn screen_closed(&mut self, session: u32, reason: SharedString, cx: &mut Context<Self>) {
        if let Some(view) = self.screens.remove(&session).and_then(|v| v.upgrade()) {
            view.update(cx, |view, cx| view.closed(reason, cx));
        }
    }

    fn assist_event(&mut self, assist: &str, event: AssistEvent, cx: &mut Context<Self>) {
        self.assistant.update(cx, |assistant, cx| assistant.event(assist, event, cx));
    }

    // ------------------------------------------------------------------------------------------ this computer

    fn save(&mut self, cx: &mut Context<Self>) {
        (self.persist)(&self.settings, cx);
        cx.notify();
    }

    pub fn set_allow_control(&mut self, on: bool, cx: &mut Context<Self>) {
        self.settings.allow_control = on;
        self.client.set_device(self.settings.allow_control, self.settings.allow_agents);
        self.save(cx);
    }

    /// Off also ends the agents' calls here and withdraws their approvals (core says hello with `allowAgents: false`).
    pub fn set_allow_agents(&mut self, on: bool, cx: &mut Context<Self>) {
        self.settings.allow_agents = on;
        self.client.set_device(self.settings.allow_control, self.settings.allow_agents);
        self.save(cx);
    }

    pub fn rename(&mut self, typed: &str, cx: &mut Context<Self>) -> Result<(), NameError> {
        let name = valid_name(typed)?;
        self.client.set_device_name(&name);
        self.settings.name = name;
        self.save(cx);
        Ok(())
    }

    pub fn remove_device(&mut self, id: String, cx: &mut Context<Self>) {
        let client = self.client.clone();
        cx.spawn(async move |this, cx| {
            let removed = client.remove_device(&id).await;
            this.update(cx, |this, cx| {
                match removed {
                    Ok(()) => this.devices.retain(|d| d.id != id),
                    Err(e) => this.problem = Some(format!("Could not remove the device: {e}").into()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub fn end_hosted_session(&mut self, session: u32, cx: &mut Context<Self>) {
        if let Err(e) = self.client.end_hosted_session(session) {
            self.problem = Some(format!("Could not end the session: {e}").into());
            cx.notify();
        }
    }

    /// Stop, the tray's "Stop sharing" and Esc twice: every agent stops and loses its approval here, and every
    /// viewer's session ends. The switches stay as they are.
    pub fn stop_everything(&mut self, cx: &mut Context<Self>) {
        self.client.stop_agents();
        self.end_viewer_sessions();
        self.overlay.update(cx, |overlay, cx| overlay.stopped(STOPPED_NOTICE, cx));
    }

    fn end_viewer_sessions(&self) {
        for session in self.client.hosted_sessions().iter().filter(|s| s.kind != SessionKind::Agent) {
            if let Err(e) = self.client.end_hosted_session(session.id) {
                log::warn!("session {} could not be ended: {e}", session.id);
            }
        }
    }

    pub fn overlay_request(&mut self, request: OverlayRequest, cx: &mut Context<Self>) {
        self.overlay.update(cx, |overlay, cx| match request {
            OverlayRequest::Show { text, marks } => overlay.show(text, marks, cx),
            OverlayRequest::Ask(question, reply) => overlay.ask(&question, Box::new(reply), cx),
            OverlayRequest::Withdraw => overlay.withdraw(cx),
            OverlayRequest::Sessions(sessions) => overlay.set_sessions(sessions, cx),
            OverlayRequest::Stopped(reason) => overlay.stopped(stopped_notice(reason), cx),
        });
    }

    // ------------------------------------------------------------------------------------------ permissions

    /// Keeps the assistant's shortcut (as global-hotkey writes it, `shift+super+Space`) out of agents' and viewers'
    /// reach, so they cannot open the bar.
    pub fn reserve_assistant_shortcut(&self, shortcut: &str) {
        let HostState::Ready(host) = &self.host else { return };
        match KeyCombo::parse(shortcut) {
            Ok(combo) => host.reserve_shortcuts(&[combo]),
            Err(e) => log::error!("the assistant shortcut {shortcut} could not be reserved: {e}"),
        }
    }

    /// Only the page's buttons call this, when the person clicks them.
    pub fn request_permission(&self, permission: Permission) {
        if let HostState::Ready(host) = &self.host {
            host.request_permission(permission);
        }
    }

    /// Reads the permissions off the drawing thread now and then, while `watching` is alive.
    pub fn watch_permissions(&mut self, cx: &mut Context<Self>) {
        let HostState::Ready(host) = &self.host else { return };
        let host = host.clone();
        self._permission_check = Some(cx.spawn(async move |this, cx| {
            loop {
                let host = host.clone();
                let now = cx.background_spawn(async move { host.permissions() }).await;
                let alive = this
                    .update(cx, |this, cx| {
                        if this.permissions != Some(now) {
                            this.permissions = Some(now);
                            cx.notify();
                        }
                    })
                    .is_ok();
                if !alive {
                    return;
                }
                cx.background_executor().timer(PERMISSION_CHECK_EVERY).await;
            }
        }));
    }

    /// Reads who has the screen now and then, and blocks this computer for viewers and agents while it is not the
    /// person signed in here, unlocked.
    pub fn watch_console(&mut self, cx: &mut Context<Self>) {
        self._console_check = Some(cx.spawn(async move |this, cx| {
            loop {
                // The session manager's answer can take a moment: read off the drawing thread.
                let now = cx.background_spawn(async { console::current() }).await;
                let alive = this
                    .update(cx, |this, cx| {
                        this.console = now;
                        this.update_hosting_block(cx);
                    })
                    .is_ok();
                if !alive {
                    return;
                }
                cx.background_executor().timer(CONSOLE_CHECK_EVERY).await;
            }
        }));
    }

    /// Tells core whether this computer may be watched or used now: not while another person has the screen, it is
    /// locked, or the overlay that shows the person what happens is missing.
    fn update_hosting_block(&mut self, cx: &mut Context<Self>) {
        let overlay_missing = (!self.overlay.read(cx).on_screen()).then_some(NO_OVERLAY);
        let block = self.console.refusal().or(overlay_missing);
        if block != self.hosting_block {
            self.hosting_block = block;
            self.client.set_hosting_blocked(block.map(str::to_owned));
            cx.notify();
        }
    }

    // ------------------------------------------------------------------------------------------ other devices

    /// Opens a window for `device`'s screen at once; it shows the screen, or why the device refused.
    pub fn open_screen(&mut self, device: &Device, control: bool, cx: &mut Context<Self>) {
        let window = screen::open_window(device.name.clone().into(), device.platform, cx);
        let (client, id) = (self.client.clone(), device.id.clone());
        cx.spawn(async move |this, cx| {
            let window = match window.await {
                Ok(window) => window,
                Err(e) => {
                    this.update(cx, |this, cx| {
                        this.problem = Some(format!("The window for the screen could not be opened: {e:#}").into());
                        cx.notify();
                    })
                    .ok();
                    return;
                }
            };
            this.update(cx, |this, cx| {
                this.windows.retain(|w| w.read(cx).is_ok());
                this.windows.push(window);
            })
            .ok();
            let opened = client.open_device(&id, control).await;
            this.update(cx, |this, cx| this.screen_opened(window, opened, cx)).ok();
        })
        .detach();
    }

    fn screen_opened(&mut self, window: WindowHandle<RemoteScreenView>, opened: agenthub_core::Result<agenthub_core::RemoteScreen>, cx: &mut App) {
        let Ok(view) = window.entity(cx) else {
            // The person closed the window while it was opening.
            if let Ok(screen) = opened {
                screen.close();
            }
            return;
        };
        match opened {
            Ok(remote) => {
                self.screens.insert(remote.session(), view.downgrade());
                let size = remote.size();
                view.update(cx, |view, cx| view.opened(Arc::new(remote), cx));
                screen::fit_window(window, size, cx);
            }
            Err(e) => view.update(cx, |view, cx| view.refused(e.to_string().into(), cx)),
        }
    }

    /// Closes every window this state opened (sign-out, or a new sign-in).
    pub fn close_windows(&mut self, cx: &mut App) {
        for window in self.windows.drain(..) {
            window.update(cx, |_, window, _| window.remove_window()).ok();
        }
        self.screens.clear();
        self.assistant.update(cx, |assistant, cx| assistant.close_bar(cx));
    }
}

const PERMISSION_CHECK_EVERY: std::time::Duration = std::time::Duration::from_secs(2);
const CONSOLE_CHECK_EVERY: std::time::Duration = std::time::Duration::from_secs(1);
/// Why nothing may watch or use this computer while the overlay's windows are not open.
pub const NO_OVERLAY: &str = "This computer cannot show what happens on it yet";

#[cfg(test)]
mod tests {
    use std::sync::atomic::Ordering;

    use gpui::TestAppContext;

    use super::*;
    use crate::devices::e2e::{CountingComputer, devices_state};

    #[gpui::test]
    fn viewers_and_agents_are_blocked_until_the_overlay_is_open_and_while_another_person_has_the_screen(cx: &mut TestAppContext) {
        let state = devices_state("block-test-device", Arc::new(CountingComputer::default()), cx);
        let overlay = state.read_with(cx, |state, _| state.overlay.clone());
        overlay.update(cx, |overlay, cx| overlay.window_opened(cx));
        assert_eq!(state.read_with(cx, |state, _| state.hosting_block), Some(NO_OVERLAY));
        for _ in 1..crate::devices::hosting::windows::OVERLAY_WINDOWS {
            overlay.update(cx, |overlay, cx| overlay.window_opened(cx));
        }
        assert_eq!(state.read_with(cx, |state, _| state.hosting_block), None);
        state.update(cx, |state, cx| {
            state.console = Console::OtherUser;
            state.update_hosting_block(cx);
        });
        assert_eq!(state.read_with(cx, |state, _| state.hosting_block), Console::OtherUser.refusal());
        state.update(cx, |state, cx| {
            state.console = Console::Ours;
            state.update_hosting_block(cx);
        });
        assert_eq!(state.read_with(cx, |state, _| state.hosting_block), None);
    }

    #[gpui::test]
    fn nothing_asks_for_a_permission_until_the_person_clicks(cx: &mut TestAppContext) {
        let computer = Arc::new(CountingComputer::default());
        let state = devices_state("permission-test-device", computer.clone(), cx);
        state.update(cx, |state, cx| state.watch_permissions(cx));
        let page_state = state.clone();
        cx.add_window(move |window, cx| gpui_component::Root::new(crate::devices::page::build(page_state, window, cx), window, cx));
        state.update(cx, |state, cx| {
            state.on_event(&Event::Connection(ConnectionState::Online), cx);
            state.on_event(&Event::Session(SessionEvent::Hosting(Vec::new())), cx);
        });
        cx.run_until_parked();
        assert!(computer.reads.load(Ordering::SeqCst) > 0, "the page reads what the system allows");
        assert!(computer.requests.lock().unwrap().is_empty(), "start, the page and events asked for nothing");
        assert_eq!(state.read_with(cx, |state, _| state.permissions), Some(Permissions { screen_capture: false, control: false }));
        state.read_with(cx, |state, _| state.request_permission(Permission::Control));
        assert_eq!(*computer.requests.lock().unwrap(), [Permission::Control], "the button's click asks once");
    }
}
