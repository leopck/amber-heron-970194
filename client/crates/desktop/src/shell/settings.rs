//! The Settings page: start at sign-in, theme, this computer's name, the account and signing out. Also the theme
//! and shortcut preferences other parts of the app read at start.

use std::str::FromStr;

use global_hotkey::hotkey::HotKey;
use gpui::{
    AnyView, App, AppContext, Context, Entity, FontWeight, InteractiveElement, IntoElement, ParentElement, Render, SharedString,
    StatefulInteractiveElement, Styled, Subscription,
    Window, div, prelude::FluentBuilder, px,
};
use gpui_component::{
    button::{Button, ButtonVariants},
    input::{Input, InputEvent, InputState},
};

use super::{AppData, Session, autostart, preferences::ThemeChoice, session, update_preferences};
use crate::{
    devices::widgets::{card, muted, switch},
    theme::{Mode, set_mode, size, theme},
};

const PAGE_WIDTH: f32 = 640.0;

/// The theme the app shows for `choice`, given the system's appearance.
pub fn mode_for(choice: ThemeChoice, system: Mode) -> Mode {
    match choice {
        ThemeChoice::System => system,
        ThemeChoice::Light => Mode::Light,
        ThemeChoice::Dark => Mode::Dark,
    }
}

/// The theme the app shows now, after the saved choice and the system's appearance.
pub(super) fn current_mode(cx: &App) -> Mode {
    mode_for(cx.global::<AppData>().preferences.theme, Mode::from_appearance(cx.window_appearance()))
}

/// Applies the saved theme choice.
pub(super) fn apply_theme(cx: &mut App) {
    let mode = current_mode(cx);
    set_mode(mode, cx);
    #[cfg(windows)]
    super::title_bar::follow(mode, cx);
}

/// The system switched between light and dark; the app's colours follow only when the theme is set to System.
pub fn appearance_changed(cx: &mut App) {
    if cx.global::<AppData>().preferences.theme == ThemeChoice::System {
        apply_theme(cx);
    } else {
        // Windows has just redrawn the title bars after the system's setting; put back the app's.
        #[cfg(windows)]
        super::title_bar::follow(current_mode(cx), cx);
    }
}

/// The saved assistant shortcut, if one was chosen and it still parses.
pub fn assistant_shortcut(cx: &App) -> Option<HotKey> {
    let written = cx.global::<AppData>().preferences.assistant_shortcut.as_deref()?;
    match HotKey::from_str(written) {
        Ok(hotkey) => Some(hotkey),
        Err(e) => {
            log::error!("the saved shortcut {written:?} is not valid: {e}");
            None
        }
    }
}

pub struct SettingsPage {
    device_name: Entity<InputState>,
    /// The server's app key, for Cloudflare's browser check.
    app_key: Entity<InputState>,
    app_key_note: Option<Result<SharedString, SharedString>>,
    /// The same shortcut control the Devices page shows.
    shortcut: AnyView,
    name_problem: Option<SharedString>,
    start_at_login: Result<bool, SharedString>,
    _subscriptions: Vec<Subscription>,
}

impl SettingsPage {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let name = cx.global::<AppData>().preferences.device.name.clone();
        let device_name = cx.new(|cx| InputState::new(window, cx).default_value(name));
        let app_key = cx.new(|cx| InputState::new(window, cx).placeholder("App key").masked(true));
        let subscriptions = vec![
            cx.subscribe_in(&device_name, window, |this, _, event: &InputEvent, _, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    this.rename(cx);
                }
            }),
            cx.observe_global::<Session>(|_, cx| cx.notify()),
            cx.observe_global::<AppData>(|_, cx| cx.notify()),
        ];
        let start_at_login = autostart::is_enabled().map_err(|e| e.to_string().into());
        let shortcut = crate::devices::shortcut_setting(window, cx);
        Self { device_name, app_key, app_key_note: None, shortcut, name_problem: None, start_at_login, _subscriptions: subscriptions }
    }

    fn rename(&mut self, cx: &mut Context<Self>) {
        let typed = self.device_name.read(cx).value();
        self.name_problem = crate::devices::rename_this_device(&typed, cx).err().map(|e| e.to_string().into());
        cx.notify();
    }

    fn set_start_at_login(&mut self, on: bool, cx: &mut Context<Self>) {
        self.start_at_login = autostart::set_enabled(on).and_then(|()| autostart::is_enabled()).map_err(|e| e.to_string().into());
        cx.notify();
    }

    fn account(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx).clone();
        let who = Session::user(cx).map_or_else(|| "Signed in".to_owned(), |u| format!("Signed in as {}", u.display_name));
        let server = Session::client(cx).map(|c| c.server().to_string()).unwrap_or_default();
        section("Account", &t)
            .child(div().text_color(t.text).child(who))
            .child(muted(server, &t))
            .child(
                div().flex().child(Button::new("sign-out").label("Sign out").danger().on_click(|_, _, cx| session::sign_out(cx).detach())),
            )
    }

    /// Keeps `key` as the server's app key, or forgets it with `None`.
    fn set_app_key(&mut self, key: Option<String>, cx: &mut Context<Self>) {
        let Some(client) = Session::client(cx) else { return };
        let forgetting = key.is_none();
        cx.spawn(async move |this, cx| {
            let result = super::login::set_app_key(&client, key.as_deref()).await;
            this.update(cx, |this, cx| {
                this.app_key_note = Some(match result {
                    Ok(()) if forgetting => Ok("The app key is forgotten.".into()),
                    Ok(()) => Ok("The app key is kept with your login.".into()),
                    Err(e) => Err(e.to_string().into()),
                });
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn save_app_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let typed = self.app_key.read(cx).value().trim().to_owned();
        if typed.is_empty() {
            self.app_key_note = Some(Err("Enter the server's app key.".into()));
            return cx.notify();
        }
        self.app_key.update(cx, |input, cx| input.set_value("", window, cx));
        self.set_app_key(Some(typed), cx);
    }

    fn app_key_section(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx).clone();
        let kept = Session::client(cx).is_some_and(|c| c.has_app_key());
        let status = match Session::cloudflare_challenge(cx) {
            Some(app_key_sent) => div()
                .text_size(px(size::SMALL))
                .text_color(t.err)
                .child(super::login::LoginError::CloudflareChallenge { app_key_sent }.to_string()),
            None if kept => muted("An app key is kept for this server.", &t),
            None => muted("Only needed when Cloudflare stops the app before it reaches your server.", &t),
        };
        section("App key", &t)
            .child(status)
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .child(div().flex_1().child(Input::new(&self.app_key)))
                    .child(Button::new("save-app-key").label("Save").on_click(cx.listener(|this, _, window, cx| this.save_app_key(window, cx))))
                    .when(kept, |d| {
                        d.child(Button::new("forget-app-key").label("Forget").on_click(cx.listener(|this, _, _, cx| this.set_app_key(None, cx))))
                    }),
            )
            .when_some(self.app_key_note.clone(), |d, note| {
                let (text, color) = match note {
                    Ok(text) => (text, t.muted),
                    Err(text) => (text, t.err),
                };
                d.child(div().text_size(px(size::SMALL)).text_color(color).child(text))
            })
    }

    fn this_computer(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx).clone();
        section("This computer", &t)
            .child(muted("The name your other devices see.", &t))
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .child(div().flex_1().child(Input::new(&self.device_name)))
                    .child(Button::new("rename").label("Save").on_click(cx.listener(|this, _, _, cx| this.rename(cx)))),
            )
            .when_some(self.name_problem.clone(), |d, problem| d.child(div().text_size(px(size::SMALL)).text_color(t.err).child(problem)))
    }

    fn appearance(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx).clone();
        let current = cx.global::<AppData>().preferences.theme;
        let choice = |choice: ThemeChoice, label: &'static str| {
            let button = Button::new(label).label(label).on_click(move |_, _, cx| {
                update_preferences(cx, |p| p.theme = choice);
                apply_theme(cx);
            });
            if choice == current { button.primary() } else { button }
        };
        section("Appearance", &t).child(div().flex().gap(px(8.)).children([
            choice(ThemeChoice::System, "System"),
            choice(ThemeChoice::Light, "Light"),
            choice(ThemeChoice::Dark, "Dark"),
        ]))
    }

    fn shortcut(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx).clone();
        section("Assistant shortcut", &t)
            .child(muted("Opens the assistant from any app.", &t))
            .child(self.shortcut.clone())
    }

    fn log_file(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx).clone();
        let reveal_label = if cfg!(target_os = "macos") { "Show in Finder" } else { "Show in Explorer" };
        let section = section("Log file", &t);
        match crate::logging::log_file() {
            Some(path) => section.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(div().flex_1().min_w_0().child(muted(path.display().to_string(), &t)))
                    .child(Button::new("reveal-log").label(reveal_label).on_click(move |_, _, cx| cx.reveal_path(path))),
            ),
            None => section.child(muted("No log file (it could not be opened).", &t)),
        }
    }

    fn start_at_login(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx).clone();
        let section = section("Start", &t);
        match &self.start_at_login {
            Ok(on) => {
                let view = cx.entity().downgrade();
                section.child(switch(
                    "start-at-login",
                    "Start AgentHub when I sign in to this computer",
                    *on,
                    move |on, _, cx| {
                        view.update(cx, |this, cx| this.set_start_at_login(on, cx)).ok();
                    },
                    cx,
                ))
            }
            Err(problem) => section.child(div().text_size(px(size::SMALL)).text_color(t.err).child(problem.clone())),
        }
    }
}

fn section(title: &'static str, t: &crate::theme::Theme) -> gpui::Div {
    card(t).child(div().text_size(px(size::H3)).font_weight(FontWeight::SEMIBOLD).text_color(t.text).child(title))
}

impl Render for SettingsPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx).clone();
        div().id("settings").size_full().overflow_y_scroll().bg(t.bg).flex().justify_center().py(px(32.)).child(
            div()
                .w(px(PAGE_WIDTH))
                .flex()
                .flex_col()
                .gap(px(16.))
                .child(div().text_size(px(size::H1)).font_weight(FontWeight::BOLD).text_color(t.text).child("Settings"))
                .child(self.account(cx))
                .child(self.app_key_section(cx))
                .child(self.this_computer(cx))
                .child(self.appearance(cx))
                .child(self.shortcut(cx))
                .child(self.start_at_login(cx))
                .child(self.log_file(cx)),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fixed_theme_ignores_the_system_appearance() {
        assert_eq!(mode_for(ThemeChoice::System, Mode::Dark), Mode::Dark);
        assert_eq!(mode_for(ThemeChoice::System, Mode::Light), Mode::Light);
        assert_eq!(mode_for(ThemeChoice::Light, Mode::Dark), Mode::Light);
        assert_eq!(mode_for(ThemeChoice::Dark, Mode::Light), Mode::Dark);
    }
}
