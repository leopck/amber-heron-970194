//! The assistant bar: a small window above other apps, opened by the global shortcut. Pick a device and an account,
//! type what to do, watch each step, type a correction while it works, stop it. After an instruction for this
//! computer the bar gives the keyboard back to the app being operated, so the agent's typing lands there.
use agenthub_core::api::Device;
use gpui::{
    App, AppContext, Bounds, Context, Entity, FontWeight, InteractiveElement, IntoElement, ParentElement, Render,
    SharedString, StatefulInteractiveElement, Styled, Subscription, Task, Window, WindowHandle, WindowBackgroundAppearance, WindowBounds, WindowKind,
    WindowOptions, div, point, prelude::FluentBuilder, px, size,
};
use gpui_component::Root;
use gpui_component::input::{Input, InputEvent, InputState};

use super::AssistantState;
use super::model::{Phase, Step};
use crate::devices::native;
use crate::devices::state::DevicesState;
use crate::devices::widgets::{ButtonKind, button, muted};
use crate::theme::{size as text_size, theme};

const BAR_SIZE: (f32, f32) = (660., 460.);
const BAR_TOP: f32 = 110.;

pub struct AssistantBar {
    devices: Entity<DevicesState>,
    assistant: Entity<AssistantState>,
    input: Entity<InputState>,
    _subscriptions: Vec<Subscription>,
}

/// Whether the bar takes the keyboard when it opens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BarKeyboard {
    /// Opened by the person (the shortcut, the tray): typing goes into the bar.
    Take,
    /// The window pictures: whatever the person types stays where it is.
    Leave,
}

/// Opens the bar, or closes it when it is open.
pub fn toggle(devices: &Entity<DevicesState>, cx: &mut App) {
    let assistant = devices.read(cx).assistant.clone();
    if assistant.read(cx).bar().is_some() {
        assistant.update(cx, |assistant, cx| assistant.close_bar(cx));
        return;
    }
    show(devices, BarKeyboard::Take, cx);
}

pub fn show(devices: &Entity<DevicesState>, keyboard: BarKeyboard, cx: &mut App) {
    let assistant = devices.read(cx).assistant.clone();
    if keyboard == BarKeyboard::Take {
        native::note_keyboard_owner();
    }
    let Some(opening) = open(devices.clone(), assistant.clone(), keyboard, cx) else {
        log::error!("no display to show the assistant bar on");
        return;
    };
    assistant.update(cx, |assistant, cx| assistant.load_accounts(cx));
    cx.spawn(async move |cx| match opening.await {
        Ok(bar) => assistant.update(cx, |assistant, _| assistant.set_bar(Some(bar.into()))),
        Err(e) => log::error!("the assistant bar could not be opened: {e:#}"),
    })
    .detach();
}

fn open(
    devices: Entity<DevicesState>,
    assistant: Entity<AssistantState>,
    keyboard: BarKeyboard,
    cx: &mut App,
) -> Option<Task<gpui::Result<WindowHandle<Root>>>> {
    let display = cx.primary_display()?;
    let screen = display.bounds();
    let bounds = Bounds {
        origin: point(screen.center().x - px(BAR_SIZE.0 / 2.), screen.origin.y + px(BAR_TOP)),
        size: size(px(BAR_SIZE.0), px(BAR_SIZE.1)),
    };
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: None,
        focus: keyboard == BarKeyboard::Take,
        kind: WindowKind::PopUp,
        is_resizable: false,
        is_minimizable: false,
        window_background: WindowBackgroundAppearance::Transparent,
        ..Default::default()
    };
    Some(cx.open_window(options, move |window, cx| {
        let bar = cx.new(|cx| AssistantBar::new(devices, assistant, window, cx));
        cx.new(|cx| Root::new(bar, window, cx))
    }))
}

impl AssistantBar {
    fn new(devices: Entity<DevicesState>, assistant: Entity<AssistantState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("What should the assistant do?"));
        input.update(cx, |input, cx| input.focus(window, cx));
        let subscriptions = vec![
            cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.send(window, cx);
                }
            }),
            cx.observe(&assistant, |_, _, cx| cx.notify()),
            cx.observe(&devices, |_, _, cx| cx.notify()),
            cx.on_release(|this, cx| this.assistant.update(cx, |assistant, _| assistant.set_bar(None))),
        ];
        let this = Self { devices, assistant, input, _subscriptions: subscriptions };
        this.pick_default_device(cx);
        this
    }

    /// Devices the assistant may work on now: connected, and allowing agents.
    fn usable_devices(&self, cx: &App) -> Vec<Device> {
        let state = self.devices.read(cx);
        if !state.server_allows_control {
            return Vec::new();
        }
        let this_id = &state.settings.id;
        let mut list: Vec<Device> = state.devices.iter().filter(|d| d.online && d.allow_agents).cloned().collect();
        list.sort_by_key(|d| (&d.id != this_id, d.name.to_lowercase()));
        list
    }

    fn pick_default_device(&self, cx: &mut Context<Self>) {
        let first = self.usable_devices(cx).first().map(|d| d.id.clone());
        self.assistant.update(cx, |assistant, _| {
            if assistant.device.is_none() {
                assistant.device = first;
            }
        });
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.input.read(cx).value().to_string();
        if text.trim().is_empty() {
            return;
        }
        self.input.update(cx, |input, cx| input.set_value("", window, cx));
        self.assistant.update(cx, |assistant, cx| assistant.send(&text, cx));
        let on_this_computer = self.assistant.read(cx).device.as_deref() == Some(self.devices.read(cx).settings.id.as_str());
        if on_this_computer {
            native::give_keyboard_back(window);
        }
    }

    fn header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx).clone();
        let assistant = self.assistant.read(cx);
        let (status, color) = match assistant.session.phase() {
            Phase::Ready => ("Ready".to_owned(), t.muted),
            Phase::Starting => ("Starting…".to_owned(), t.warn),
            Phase::Working => ("Working".to_owned(), t.ok),
            Phase::Listening => ("Done · listening".to_owned(), t.accent),
            Phase::Stopped(reason) => (format!("Stopped: {reason}"), t.muted),
        };
        let running = assistant.session.is_running();
        let agent = assistant.session.agent().map(str::to_owned);
        let state = self.assistant.clone();
        div()
            .flex()
            .items_center()
            .gap(px(10.))
            .child(div().text_size(px(text_size::H3)).font_weight(FontWeight::BOLD).text_color(t.text).child("Assistant"))
            .child(div().text_size(px(text_size::SMALL)).text_color(color).child(status))
            .children(agent.map(|a| muted(a, &t)))
            .child(div().flex_1())
            .when(running, |d| {
                d.child(button("stop-assistant", "Stop", ButtonKind::Danger, Some(Box::new(move |_, _, cx| state.update(cx, |s, cx| s.stop(cx)))), cx))
            })
    }

    fn choices(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx).clone();
        let assistant = self.assistant.read(cx);
        let locked = assistant.session.is_running();
        let chosen_device = assistant.device.clone();
        let chosen_account = assistant.account.clone();
        let accounts = assistant.accounts.clone();
        let devices = self.usable_devices(cx);
        let this_id = self.devices.read(cx).settings.id.clone();
        let chip = |id: SharedString, label: String, chosen: bool, pick: Box<dyn Fn(&mut AssistantState)>, cx: &mut Context<Self>| {
            let state = self.assistant.clone();
            let on_click: Option<crate::devices::widgets::ClickHandler> = (!locked).then(|| {
                Box::new(move |_: &gpui::ClickEvent, _: &mut Window, cx: &mut App| {
                    state.update(cx, |s, cx| {
                        pick(s);
                        cx.notify();
                    })
                }) as _
            });
            button(id, label, if chosen { ButtonKind::Primary } else { ButtonKind::Plain }, on_click, cx)
        };
        let device_chips: Vec<_> = devices
            .into_iter()
            .map(|d| {
                let label = if d.id == this_id { format!("{} (this computer)", d.name) } else { d.name.clone() };
                let chosen = chosen_device.as_deref() == Some(d.id.as_str());
                let id = d.id.clone();
                chip(format!("device-{}", d.id).into(), label, chosen, Box::new(move |s| s.device = Some(id.clone())), cx)
            })
            .collect();
        let no_devices = match (self.devices.read(cx).server_allows_control, device_chips.is_empty()) {
            (false, _) => Some(muted("Device control is turned off on this server (DEVICE_CONTROL).", &t)),
            (true, true) => Some(muted("No device allows agents now. Turn on Allow agents under Devices.", &t)),
            (true, false) => None,
        };
        let mut account_chips = vec![chip("account-auto".into(), "Automatic".into(), chosen_account.is_none(), Box::new(|s| s.account = None), cx)];
        for account in accounts {
            let chosen = chosen_account.as_deref() == Some(account.id.as_str());
            let id = account.id.clone();
            account_chips.push(chip(format!("account-{}", account.id).into(), account.label, chosen, Box::new(move |s| s.account = Some(id.clone())), cx));
        }
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(div().flex().flex_wrap().items_center().gap(px(6.)).child(muted("On", &t)).children(device_chips).children(no_devices))
            .child(div().flex().flex_wrap().items_center().gap(px(6.)).child(muted("With", &t)).children(account_chips))
    }

    fn steps(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx).clone();
        let steps: Vec<Step> = self.assistant.read(cx).session.steps().cloned().collect();
        let rows = steps.into_iter().map(|step| match step {
            Step::You { text, correction } => div()
                .self_end()
                .max_w(px(480.))
                .px(px(10.))
                .py(px(6.))
                .rounded(px(8.))
                .bg(t.accent_soft)
                .text_color(t.text)
                .child(if correction { format!("Correction: {text}") } else { text }),
            Step::Says(text) => div().text_color(t.text).child(text),
            Step::Did(lines) => div().flex().flex_col().text_size(px(text_size::SMALL)).text_color(t.text_2).children(lines.into_iter().map(|l| div().child(format!("→ {l}")))),
            Step::Showed { text, frames } => div()
                .px(px(10.))
                .py(px(6.))
                .rounded(px(8.))
                .border_1()
                .border_color(t.accent)
                .text_color(t.text)
                .child(if frames > 0 { format!("{text} ({frames} framed on the screen)") } else { text }),
            Step::Problem(text) => div().text_color(t.err).child(text),
        });
        div().id("assistant-steps").flex_1().overflow_y_scroll().flex().flex_col().gap(px(8.)).text_size(px(text_size::BODY - 1.)).children(rows)
    }
}

impl Render for AssistantBar {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx).clone();
        let running = self.assistant.read(cx).session.is_running();
        let label = if running { "Correct" } else { "Start" };
        let entity = cx.entity();
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap(px(12.))
            .p(px(16.))
            .rounded(px(14.))
            .border_1()
            .border_color(t.border_2)
            .bg(t.bg_2)
            .font_family(t.font.clone())
            .child(self.header(cx))
            .child(self.choices(cx))
            .child(self.steps(cx))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(div().flex_1().child(Input::new(&self.input)))
                    .child(button("send", label, ButtonKind::Primary, Some(Box::new(move |_, window, cx| entity.update(cx, |bar, cx| bar.send(window, cx)))), cx)),
            )
    }
}
