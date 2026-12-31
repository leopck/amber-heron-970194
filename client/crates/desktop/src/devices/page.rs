//! The Devices page: this computer (its name, the two switches, what the system allows, who uses it now, the
//! assistant's shortcut) and the person's other devices, to watch, control or remove.
use std::time::{SystemTime, UNIX_EPOCH};

use agenthub_core::api::Device;
use agenthub_core::{ConnectionState, SessionKind};
use agenthub_device::Permission;
use agenthub_device::prompts::ALLOW_AGENTS_EXPLANATION;
use gpui::{
    App, AppContext, Context, Entity, FocusHandle, FontWeight, InteractiveElement, IntoElement, KeyDownEvent, ParentElement, Render,
    SharedString, StatefulInteractiveElement, Styled, Subscription, Window, div, prelude::FluentBuilder, px,
};
use gpui_component::input::{Input, InputEvent, InputState};

use super::list::{ordered, platform_name, presence, reach};
use super::shortcut;
use super::state::{DevicesState, HostState};
use super::widgets::{ButtonKind, ClickHandler, button, card, dot, muted, switch};
use crate::theme::{Theme, size as text_size, theme};

const ALLOW_CONTROL_EXPLANATION: &str =
    "Your other devices may watch this screen, and use its mouse and keyboard. A bar at the top of the screen shows who is connected.";

const SERVER_SWITCHED_OFF: &str =
    "Device control is turned off on this server (DEVICE_CONTROL), so no device can be watched, controlled or used by agents.";

pub struct DevicesPage {
    state: Entity<DevicesState>,
    name: Entity<InputState>,
    recording_shortcut: bool,
    shortcut_problem: Option<SharedString>,
    shortcut_focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl DevicesPage {
    pub fn new(state: Entity<DevicesState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let current_name = state.read(cx).settings.name.clone();
        let name = cx.new(|cx| {
            let mut input = InputState::new(window, cx).placeholder("This computer's name");
            input.set_value(current_name, window, cx);
            input
        });
        let subscriptions = vec![
            cx.observe(&state, |_, _, cx| cx.notify()),
            cx.subscribe_in(&name, window, |this, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.rename(cx);
                }
            }),
        ];
        Self { state, name, recording_shortcut: false, shortcut_problem: None, shortcut_focus: cx.focus_handle(), _subscriptions: subscriptions }
    }

    fn rename(&mut self, cx: &mut Context<Self>) {
        let typed = self.name.read(cx).value().to_string();
        self.state.update(cx, |state, cx| {
            state.problem = state.rename(&typed, cx).err().map(|e| e.to_string().into());
            cx.notify();
        });
    }

    fn on_state(&self, change: impl Fn(&mut DevicesState, &mut Context<DevicesState>) + 'static) -> ClickHandler {
        let state = self.state.clone();
        Box::new(move |_, _, cx| state.update(cx, |s, cx| change(s, cx)))
    }

    fn this_computer(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx).clone();
        let state = self.state.read(cx);
        let settings = state.settings.clone();
        let (control_state, agents_state) = (self.state.clone(), self.state.clone());
        card(&t)
            .child(heading("This computer", &t))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(div().w(px(320.)).child(Input::new(&self.name)))
                    .child(button("rename", "Rename", ButtonKind::Plain, Some(Box::new(cx.listener(|this, _, _, cx| this.rename(cx)))), cx)),
            )
            .child(switch(
                "allow-control",
                "Allow control",
                settings.allow_control,
                move |on, _, cx| control_state.update(cx, |s, cx| s.set_allow_control(on, cx)),
                cx,
            ))
            .child(muted(ALLOW_CONTROL_EXPLANATION, &t).pl(px(44.)))
            .child(switch(
                "allow-agents",
                "Allow agents",
                settings.allow_agents,
                move |on, _, cx| agents_state.update(cx, |s, cx| s.set_allow_agents(on, cx)),
                cx,
            ))
            .child(muted(ALLOW_AGENTS_EXPLANATION, &t).pl(px(44.)))
            .child(self.permissions(cx))
            .child(self.in_use(cx))
            .child(self.shortcut(cx))
    }

    fn permissions(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx).clone();
        let state = self.state.read(cx);
        let rows: Vec<gpui::AnyElement> = match (&state.host, state.permissions) {
            (HostState::Failed(reason), _) => {
                vec![div().text_color(t.err).child(format!("This computer cannot be shown or controlled: {reason}")).into_any_element()]
            }
            (HostState::Ready(_), None) => vec![muted("Checking what the system allows…", &t).into_any_element()],
            (HostState::Ready(_), Some(permissions)) => [Permission::ScreenCapture, Permission::Control]
                .into_iter()
                .map(|permission| {
                    let granted = permissions.has(permission);
                    let state = self.state.clone();
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(dot(if granted { t.ok } else { t.warn }))
                        .child(div().text_color(t.text).child(permission.to_string()))
                        .child(muted(if granted { "Allowed" } else { "Not allowed yet" }, &t))
                        .when(!granted, |d| {
                            d.child(button(
                                SharedString::from(format!("request-{permission:?}")),
                                "Allow…",
                                ButtonKind::Plain,
                                Some(Box::new(move |_, _, cx| state.read(cx).request_permission(permission))),
                                cx,
                            ))
                        })
                        .into_any_element()
                })
                .collect(),
        };
        div().flex().flex_col().gap(px(6.)).pt(px(6.)).child(subheading("What the system allows", &t)).children(rows)
    }

    fn in_use(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx).clone();
        let sessions = self.state.read(cx).hosting.clone();
        let rows = sessions.iter().map(|session| {
            let what = match session.kind {
                SessionKind::View => format!("{} is watching", session.from),
                SessionKind::Control => format!("{} is controlling", session.from),
                SessionKind::Agent => "An agent is using this computer".to_owned(),
            };
            let id = session.id;
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(dot(t.err))
                .child(div().text_color(t.text).child(what))
                .when(session.kind != SessionKind::Agent, |d| {
                    d.child(button(SharedString::from(format!("end-{id}")), "End", ButtonKind::Plain, Some(self.on_state(move |s, cx| s.end_hosted_session(id, cx))), cx))
                })
        });
        let nobody = sessions.is_empty().then(|| muted("Nobody is watching or using this computer.", &t));
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .pt(px(6.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(subheading("Now", &t))
                    .child(div().flex_1())
                    .child(button("stop-all", "Stop everything", ButtonKind::Danger, Some(self.on_state(|s, cx| s.stop_everything(cx))), cx)),
            )
            .children(rows)
            .children(nobody)
    }

    fn shortcut(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx).clone();
        let current = crate::app::shortcut::current(cx).map(|hotkey| shortcut::label(&hotkey.into_string()));
        let text = match (self.recording_shortcut, current) {
            (true, _) => "Press the new shortcut…".to_owned(),
            (false, Some(current)) => format!("The assistant opens with {current} in any app."),
            (false, None) => "The assistant's shortcut is not available on this computer.".to_owned(),
        };
        div()
            .id("assistant-shortcut")
            .track_focus(&self.shortcut_focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| this.record_shortcut(event, cx)))
            .flex()
            .flex_col()
            .gap(px(6.))
            .pt(px(6.))
            .child(subheading("Assistant", &t))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(div().text_color(t.text).child(text))
                    .child(button(
                        "change-shortcut",
                        if self.recording_shortcut { "Cancel" } else { "Change" },
                        ButtonKind::Plain,
                        Some(Box::new(cx.listener(|this, _, window, cx| {
                            this.recording_shortcut = !this.recording_shortcut;
                            this.shortcut_problem = None;
                            if this.recording_shortcut {
                                window.focus(&this.shortcut_focus, cx);
                            }
                            cx.notify();
                        }))),
                        cx,
                    )),
            )
            .children(self.shortcut_problem.clone().map(|p| div().text_color(t.err).child(p)))
    }

    fn record_shortcut(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        if !self.recording_shortcut || event.keystroke.is_modifier_key() {
            return;
        }
        cx.stop_propagation();
        let Some(written) = shortcut::from_keystroke(&event.keystroke) else {
            self.shortcut_problem = Some("Hold Ctrl, Alt or Cmd/Win with the key.".into());
            cx.notify();
            return;
        };
        self.recording_shortcut = false;
        self.shortcut_problem = match written.parse() {
            Err(e) => Some(format!("Not a shortcut: {e}").into()),
            Ok(hotkey) => match crate::app::shortcut::change(cx, hotkey) {
                Ok(()) => {
                    crate::shell::update_preferences(cx, |preferences| preferences.assistant_shortcut = Some(written.clone()));
                    None
                }
                Err(e) => Some(format!("That shortcut is not available: {e}").into()),
            },
        };
        cx.notify();
    }

    fn other_devices(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx).clone();
        let state = self.state.read(cx);
        let this_id = state.settings.id.clone();
        let now_ms = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64);
        let devices: Vec<Device> = ordered(&state.devices, &this_id).into_iter().filter(|d| d.id != this_id).cloned().collect();
        let connection = connection_line(&state.connection);
        let switched_off = (state.connection == ConnectionState::Online && !state.server_allows_control).then(|| SERVER_SWITCHED_OFF);
        let problem = state.problem.clone();
        let mut rows = Vec::with_capacity(devices.len());
        for device in &devices {
            rows.push(self.device_row(device, now_ms, cx));
        }
        let empty = rows.is_empty().then(|| muted("Your other computers and phones appear here once AgentHub runs on them signed in as you.", &t));
        card(&t)
            .child(heading("Your devices", &t))
            .children(connection.map(|c| muted(c, &t)))
            .children(switched_off.map(|s| div().text_color(t.warn).child(s)))
            .children(problem.map(|p| div().text_color(t.err).child(p)))
            .children(rows)
            .children(empty)
    }

    fn device_row(&self, device: &Device, now_ms: i64, cx: &mut Context<Self>) -> gpui::AnyElement {
        let t = theme(cx).clone();
        let server_allows = self.state.read(cx).server_allows_control;
        let can = reach(device);
        let id = device.id.clone();
        let open = |control: bool| -> Option<ClickHandler> {
            let device = device.clone();
            let enabled = server_allows && if control { can.control } else { can.watch };
            enabled.then(|| self.on_state(move |s, cx| s.open_screen(&device, control, cx)))
        };
        let why_not = (device.online && !device.allow_control).then(|| muted("Allow control is off on it", &t));
        div()
            .flex()
            .items_center()
            .gap(px(10.))
            .py(px(6.))
            .border_t_1()
            .border_color(t.border)
            .child(dot(if device.online { t.ok } else { t.muted }))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .child(div().text_color(t.text).font_weight(FontWeight::MEDIUM).child(device.name.clone()))
                    .child(muted(format!("{} · {}", platform_name(device.platform), presence(device, now_ms)), &t)),
            )
            .children(why_not)
            .child(button(SharedString::from(format!("watch-{id}")), "Watch", ButtonKind::Plain, open(false), cx))
            .child(button(SharedString::from(format!("control-{id}")), "Control", ButtonKind::Primary, open(true), cx))
            .child(button(
                SharedString::from(format!("remove-{id}")),
                "Remove",
                ButtonKind::Danger,
                Some(self.on_state(move |s, cx| s.remove_device(id.clone(), cx))),
                cx,
            ))
            .into_any_element()
    }
}

fn connection_line(connection: &ConnectionState) -> Option<String> {
    match connection {
        ConnectionState::Online => None,
        ConnectionState::Connecting => Some("Connecting…".into()),
        ConnectionState::Offline { reason } => Some(format!("Offline: {reason}. Trying again.")),
        ConnectionState::NeedsAccessLogin { .. } => Some("The server wants a Cloudflare Access login first.".into()),
        ConnectionState::Replaced => Some("Another AgentHub on this computer took over this device.".into()),
        ConnectionState::Refused { reason } => Some(format!("The server refused this computer: {reason}")),
        ConnectionState::Disabled => Some("Not connected.".into()),
    }
}

fn heading(text: &'static str, t: &Theme) -> impl IntoElement {
    div().text_size(px(text_size::H3)).font_weight(FontWeight::BOLD).text_color(t.text).child(text)
}

fn subheading(text: &'static str, t: &Theme) -> impl IntoElement {
    div().text_size(px(text_size::SMALL)).font_weight(FontWeight::BOLD).text_color(t.text_2).child(text)
}

impl Render for DevicesPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx).clone();
        div()
            .id("devices-page")
            .size_full()
            .overflow_y_scroll()
            .bg(t.bg)
            .font_family(t.font.clone())
            .text_size(px(text_size::BODY - 0.5))
            .child(
                div()
                    .max_w(px(820.))
                    .mx_auto()
                    .flex()
                    .flex_col()
                    .gap(px(16.))
                    .p(px(24.))
                    .child(self.this_computer(cx))
                    .child(self.other_devices(cx)),
            )
    }
}

/// Builds the page for the main window.
pub fn build(state: Entity<DevicesState>, window: &mut Window, cx: &mut App) -> gpui::AnyView {
    cx.new(|cx| DevicesPage::new(state, window, cx)).into()
}
