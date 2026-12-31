//! The Devices page: this computer (its name, the two switches, what the system allows, who uses it now, the
//! assistant's shortcut) and the person's other devices, to watch, control or remove.
use std::time::{SystemTime, UNIX_EPOCH};

use agenthub_core::api::Device;
use agenthub_core::{ConnectionState, SessionKind};
use agenthub_device::Permission;
use agenthub_device::prompts::ALLOW_AGENTS_EXPLANATION;
use gpui::{
    AnyView, App, AppContext, Context, Entity, FontWeight, InteractiveElement, IntoElement, ParentElement, Render,
    SharedString, StatefulInteractiveElement, Styled, Subscription, Window, div, prelude::FluentBuilder, px,
};
use gpui_component::input::{Input, InputEvent, InputState};

use super::list::{ordered, platform_name, presence, reach};
use super::shortcut;
use super::state::{DevicesState, HostState, NO_DEVICE_LINK};
use super::widgets::{ButtonKind, ClickHandler, button, card, dot, inactive_switch, muted, switch};
use crate::theme::{Theme, size as text_size, theme};

const ALLOW_CONTROL_EXPLANATION: &str =
    "Your other devices may watch this screen, and use its mouse and keyboard. A bar at the top of the screen shows who is connected.";

/// Beside both switches while they are off, on every platform.
const WHO_CAN_USE: &str = "Whoever controls your AgentHub server, or your login, can use this computer while this is on.";

const SERVER_SWITCHED_OFF: &str =
    "Device control is turned off on this server (DEVICE_CONTROL), so no device can be watched, controlled or used by agents.";

pub struct DevicesPage {
    state: Entity<DevicesState>,
    name: Entity<InputState>,
    shortcut: AnyView,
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
        let shortcut = shortcut::setting(window, cx);
        Self { state, name, shortcut, _subscriptions: subscriptions }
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

    /// Shown instead of the device list while the server refuses the device link.
    fn no_device_link(&self, reason: &str, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx).clone();
        card(&t)
            .debug_selector(|| "no-device-link".into())
            .child(heading("Devices are not available on this server", &t))
            .child(div().text_color(t.text).child(NO_DEVICE_LINK))
            .child(muted(format!("The server's answer: {reason}"), &t))
    }

    /// The two switches; they take no clicks while the server offers no devices, since neither could do anything.
    fn switches(&self, cx: &mut Context<Self>) -> [gpui::AnyElement; 2] {
        let state = self.state.read(cx);
        let settings = state.settings.clone();
        if !state.server_offers_devices() {
            return [
                inactive_switch("allow-control", "Allow control", settings.allow_control, cx).debug_selector(|| "allow-control".into()).into_any_element(),
                inactive_switch("allow-agents", "Allow agents", settings.allow_agents, cx).debug_selector(|| "allow-agents".into()).into_any_element(),
            ];
        }
        let (control_state, agents_state) = (self.state.clone(), self.state.clone());
        [
            switch("allow-control", "Allow control", settings.allow_control, move |on, _, cx| control_state.update(cx, |s, cx| s.set_allow_control(on, cx)), cx)
                .debug_selector(|| "allow-control".into())
                .into_any_element(),
            switch("allow-agents", "Allow agents", settings.allow_agents, move |on, _, cx| agents_state.update(cx, |s, cx| s.set_allow_agents(on, cx)), cx)
                .debug_selector(|| "allow-agents".into())
                .into_any_element(),
        ]
    }

    fn this_computer(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx).clone();
        let settings = self.state.read(cx).settings.clone();
        let warning = |t: &Theme| div().pl(px(44.)).text_size(px(text_size::SMALL)).text_color(t.warn).child(WHO_CAN_USE);
        let [allow_control, allow_agents] = self.switches(cx);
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
            .child(allow_control)
            .child(muted(ALLOW_CONTROL_EXPLANATION, &t).pl(px(44.)))
            .children((!settings.allow_control).then(|| warning(&t)))
            .child(allow_agents)
            .child(muted(ALLOW_AGENTS_EXPLANATION, &t).pl(px(44.)))
            .children((!settings.allow_agents).then(|| warning(&t)))
            .child(self.permissions(cx))
            .child(self.in_use(cx))
            .child(self.shortcut.clone())
    }

    fn permissions(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx).clone();
        let state = self.state.read(cx);
        // Asking the system for a permission nothing could use yet would only puzzle the person.
        let can_ask = state.server_offers_devices();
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
                            let ask: Option<ClickHandler> = can_ask.then(|| Box::new(move |_: &gpui::ClickEvent, _: &mut Window, cx: &mut App| state.read(cx).request_permission(permission)) as _);
                            d.child(button(SharedString::from(format!("request-{permission:?}")), "Allow…", ButtonKind::Plain, ask, cx).debug_selector(move || format!("request-{permission:?}")))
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
        let stop = self.state.read(cx).server_offers_devices().then(|| self.on_state(|s, cx| s.stop_everything(cx)));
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
        let blocked = self.state.read(cx).hosting_block.map(|reason| {
            div().text_color(t.warn).child(format!("{reason}, so nobody can watch or use it now."))
        });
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
                    .child(button("stop-all", "Stop everything", ButtonKind::Danger, stop, cx).debug_selector(|| "stop-all".into())),
            )
            .children(blocked)
            .children(rows)
            .children(nobody)
    }

    fn other_devices(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx).clone();
        let state = self.state.read(cx);
        let this_id = state.settings.id.clone();
        let now_ms = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64);
        let devices: Vec<Device> = ordered(&state.devices, &this_id).into_iter().filter(|d| d.id != this_id).cloned().collect();
        let connection = connection_line(&state.connection);
        let switched_off = (state.connection == ConnectionState::Online && !state.server_allows_control).then_some(SERVER_SWITCHED_OFF);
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
        // The page shows its own notice instead of the list.
        ConnectionState::Unavailable { .. } => None,
        ConnectionState::NeedsAccessLogin { .. } => Some("The server wants a Cloudflare Access login first.".into()),
        ConnectionState::CloudflareChallenge { app_key_sent: false } => {
            Some("Cloudflare's browser check stops this app; set the app key in Settings.".into())
        }
        ConnectionState::CloudflareChallenge { app_key_sent: true } => {
            Some("Cloudflare's browser check stops this app although the app key was sent; check the app key in Settings.".into())
        }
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
        let refusal = match &self.state.read(cx).connection {
            ConnectionState::Unavailable { reason } => Some(reason.clone()),
            _ => None,
        };
        let (notice, devices) = match refusal {
            Some(reason) => (Some(self.no_device_link(&reason, cx).into_any_element()), None),
            None => (None, Some(self.other_devices(cx).into_any_element())),
        };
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
                    .children(notice)
                    .child(self.this_computer(cx))
                    .children(devices),
            )
    }
}

/// Builds the page for the main window.
pub fn build(state: Entity<DevicesState>, window: &mut Window, cx: &mut App) -> gpui::AnyView {
    cx.new(|cx| DevicesPage::new(state, window, cx)).into()
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use agenthub_core::Event;
    use gpui::{Modifiers, TestAppContext, VisualTestContext};

    use super::*;
    use crate::devices::e2e::{CountingComputer, devices_state};

    const UNUSABLE: [&str; 4] = ["allow-control", "allow-agents", "request-Control", "stop-all"];

    fn click(selector: &'static str, cx: &mut VisualTestContext) {
        let bounds = cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is on the page"));
        cx.simulate_click(bounds.center(), Modifiers::default());
    }

    #[gpui::test]
    fn without_a_device_link_nothing_that_needs_it_takes_a_click_until_the_server_offers_it(cx: &mut TestAppContext) {
        let computer = Arc::new(CountingComputer::default());
        let state = devices_state("page-test-device", computer.clone(), cx);
        state.update(cx, |state, cx| {
            state.on_event(&Event::Connection(ConnectionState::Unavailable { reason: "it answered 404".into() }), cx);
            state.permissions = Some(agenthub_device::Permissions { screen_capture: false, control: false });
        });
        let page_state = state.clone();
        let window = cx.add_window(move |window, cx| gpui_component::Root::new(build(page_state, window, cx), window, cx));
        let cx = &mut VisualTestContext::from_window(window.into(), cx);
        cx.run_until_parked();
        assert!(cx.debug_bounds("no-device-link").is_some(), "the page says why");
        for selector in UNUSABLE {
            click(selector, cx);
        }
        let overlay = state.read_with(cx, |state, _| state.overlay.clone());
        assert_eq!(state.read_with(cx, |state, _| (state.settings.allow_control, state.settings.allow_agents)), (false, false));
        assert!(computer.requests.lock().unwrap().is_empty(), "no permission was asked for");
        assert_eq!(overlay.read_with(cx, |overlay, _| overlay.notice), None, "Stop everything did nothing");

        state.update(cx, |state, cx| state.on_event(&Event::Connection(ConnectionState::Online), cx));
        cx.run_until_parked();
        assert!(cx.debug_bounds("no-device-link").is_none(), "the notice goes by itself");
        click("allow-control", cx);
        click("request-Control", cx);
        assert!(state.read_with(cx, |state, _| state.settings.allow_control), "the switch works again");
        assert_eq!(*computer.requests.lock().unwrap(), [Permission::Control]);
    }
}
