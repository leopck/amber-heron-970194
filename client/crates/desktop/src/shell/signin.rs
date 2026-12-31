//! The sign-in page, after the website's login screen: server address, user name and password, then the forced
//! change of a temporary password. The main window shows it while [`Session`] has no client.

use gpui::{
    App, AppContext, Context, Entity, FontWeight, IntoElement, ParentElement, Render, SharedString, Styled, Subscription,
    Task, Window, div, prelude::FluentBuilder, px,
};
use gpui_component::{
    Disableable,
    button::{Button, ButtonVariants},
    input::{Input, InputEvent, InputState},
};

use super::{
    AppData,
    address::ServerAddress,
    login::LoginError,
    session::{self, Phase, Session, SignedOutReason},
};
use crate::theme::{size, theme};

const CARD_WIDTH: f32 = 380.0;

/// What the page asks for, after the session's phase.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Form {
    SignIn,
    NewPassword,
    /// The saved login waits for the server's app key (Cloudflare's browser check).
    AppKey,
    /// Checking the saved login at start.
    Waiting,
}

fn form_for(phase: &Phase) -> Form {
    match phase {
        Phase::SignedOut(_) | Phase::SignedIn { .. } => Form::SignIn,
        Phase::MustChangePassword { .. } => Form::NewPassword,
        Phase::NeedsAppKey { .. } => Form::AppKey,
        Phase::Restoring => Form::Waiting,
    }
}

pub struct SignInView {
    server: Entity<InputState>,
    username: Entity<InputState>,
    password: Entity<InputState>,
    new_password: Entity<InputState>,
    repeat_password: Entity<InputState>,
    /// The server's app key, for Cloudflare's browser check; shown once the check stopped a sign-in.
    app_key: Entity<InputState>,
    ask_app_key: bool,
    error: Option<SharedString>,
    /// The address as typed is plain http on a private network.
    unencrypted: bool,
    busy: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl SignInView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let saved_server = cx.global::<AppData>().preferences.server.as_ref().map(|u| u.as_str().trim_end_matches('/').to_owned());
        let field = |placeholder: &'static str, masked: bool, window: &mut Window, cx: &mut Context<Self>| {
            cx.new(|cx| InputState::new(window, cx).placeholder(placeholder).masked(masked))
        };
        let server = cx.new(|cx| {
            InputState::new(window, cx).placeholder("https://agenthub.example.invalid").default_value(saved_server.unwrap_or_default())
        });
        let username = field("User name", false, window, cx);
        let password = field("Password", true, window, cx);
        let new_password = field("New password", true, window, cx);
        let repeat_password = field("New password again", true, window, cx);
        let app_key = field("App key", true, window, cx);
        let mut subscriptions = vec![
            cx.subscribe_in(&server, window, |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => this.address_changed(cx),
                InputEvent::PressEnter { .. } => this.submit(window, cx),
                _ => {}
            }),
            cx.observe_global::<Session>(|this, cx| {
                this.error = this.signed_out_notice(cx);
                cx.notify();
            }),
        ];
        for input in [&username, &password, &new_password, &repeat_password, &app_key] {
            subscriptions.push(cx.subscribe_in(input, window, |this, _, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    this.submit(window, cx);
                }
            }));
        }
        let mut view = Self {
            server,
            username,
            password,
            new_password,
            repeat_password,
            app_key,
            ask_app_key: false,
            error: None,
            unencrypted: false,
            busy: None,
            _subscriptions: subscriptions,
        };
        view.address_changed(cx);
        view.error = view.signed_out_notice(cx);
        view
    }

    /// Types made-up values into the fields, for `--shell-pictures`.
    #[cfg(feature = "window-pictures")]
    pub fn fill_for_pictures(&mut self, server: &str, username: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.server.update(cx, |input, cx| input.set_value(server.to_owned(), window, cx));
        self.username.update(cx, |input, cx| input.set_value(username.to_owned(), window, cx));
        self.address_changed(cx);
    }

    /// Shows the form as after Cloudflare's browser check stopped a sign-in, for `--shell-pictures`.
    #[cfg(feature = "window-pictures")]
    pub fn show_challenge_for_pictures(&mut self, cx: &mut Context<Self>) {
        self.ask_app_key = true;
        self.error = Some(LoginError::CloudflareChallenge { app_key_sent: false }.to_string().into());
        cx.notify();
    }

    fn signed_out_notice(&self, cx: &App) -> Option<SharedString> {
        match Session::phase(cx) {
            Phase::SignedOut(SignedOutReason::EndedByServer) => Some("The server ended your login. Please sign in again.".into()),
            Phase::NeedsAppKey { app_key_sent, .. } => Some(LoginError::CloudflareChallenge { app_key_sent: *app_key_sent }.to_string().into()),
            _ => None,
        }
    }

    /// The app key as typed, or `None` when the field is blank.
    fn typed_app_key(&self, cx: &App) -> Option<String> {
        let key = self.app_key.read(cx).value();
        let key = key.trim();
        (!key.is_empty()).then(|| key.to_owned())
    }

    fn address_changed(&mut self, cx: &mut Context<Self>) {
        let typed = self.server.read(cx).value();
        let unencrypted = ServerAddress::parse(&typed).is_ok_and(|a| a.is_unencrypted());
        if unencrypted != self.unencrypted {
            self.unencrypted = unencrypted;
            cx.notify();
        }
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            return;
        }
        match form_for(Session::phase(cx)) {
            Form::SignIn => self.sign_in(cx),
            Form::NewPassword => self.save_new_password(cx),
            Form::AppKey => self.provide_app_key(cx),
            Form::Waiting => {}
        }
        window.refresh();
    }

    fn sign_in(&mut self, cx: &mut Context<Self>) {
        let address = match ServerAddress::parse(&self.server.read(cx).value()) {
            Ok(address) => address,
            Err(e) => return self.show_error(e.to_string(), cx),
        };
        let attempt = super::SignInAttempt {
            server: address.url().clone(),
            username: self.username.read(cx).value().to_string(),
            password: self.password.read(cx).value().to_string(),
            app_key: self.typed_app_key(cx),
        };
        let task = super::sign_in(attempt, cx);
        self.run(task, cx);
    }

    fn provide_app_key(&mut self, cx: &mut Context<Self>) {
        let Some(key) = self.typed_app_key(cx) else { return self.show_error("Enter the server's app key.".into(), cx) };
        let task = session::provide_app_key(key, cx);
        self.run(task, cx);
    }

    fn save_new_password(&mut self, cx: &mut Context<Self>) {
        let (new, repeated) = (self.new_password.read(cx).value().to_string(), self.repeat_password.read(cx).value().to_string());
        let task = session::replace_temporary_password(new, repeated, cx);
        self.run(task, cx);
    }

    fn run(&mut self, task: Task<Result<(), LoginError>>, cx: &mut Context<Self>) {
        self.error = None;
        self.busy = Some(cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.busy = None;
                if let Err(LoginError::CloudflareChallenge { .. }) = &result {
                    this.ask_app_key = true;
                }
                this.error = result.err().map(|e| e.to_string().into());
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    fn show_error(&mut self, message: String, cx: &mut Context<Self>) {
        self.error = Some(message.into());
        cx.notify();
    }

    fn sign_in_form(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(heading("Sign in", cx))
            .child(labelled("Server", Input::new(&self.server), cx))
            .when(self.unencrypted, |d| {
                d.child(note(
                    "This address uses plain http: your password crosses this network unencrypted. Use it only on a network you trust.",
                    theme(cx).warn,
                ))
            })
            .child(labelled("User name", Input::new(&self.username), cx))
            .child(labelled("Password", Input::new(&self.password), cx))
            .when(self.ask_app_key, |d| d.child(labelled("App key", Input::new(&self.app_key), cx)))
            .child(self.actions("sign-in", "Sign in", cx))
    }

    fn app_key_form(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(heading("App key needed", cx))
            .child(labelled("App key", Input::new(&self.app_key), cx))
            .child(self.actions("save-app-key", "Continue", cx))
            .child(Button::new("other-server").label("Sign in to another server").ghost().on_click(|_, _, cx| session::skip_app_key(cx)))
    }

    fn new_password_form(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let name = Session::user(cx).map(|u| u.display_name).unwrap_or_default();
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(heading("Choose a new password", cx))
            .child(note(format!("{name}, you signed in with a temporary password. Choose your own to continue."), theme(cx).text_2))
            .child(labelled("New password", Input::new(&self.new_password), cx))
            .child(labelled("Repeat it", Input::new(&self.repeat_password), cx))
            .child(self.actions("save-password", "Save password", cx))
            .child(Button::new("cancel-password").label("Sign out").ghost().on_click(|_, _, cx| session::sign_out(cx).detach()))
    }

    fn actions(&self, id: &'static str, label: &'static str, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let busy = self.busy.is_some();
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .when_some(self.error.clone(), |d, error| d.child(note(error, t.err)))
            .child(
                Button::new(id)
                    .label(if busy { "One moment…" } else { label })
                    .primary()
                    .disabled(busy)
                    .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))),
            )
    }
}

fn heading(text: &'static str, cx: &App) -> impl IntoElement {
    div().text_size(px(size::H2)).font_weight(FontWeight::SEMIBOLD).text_color(theme(cx).text).child(text)
}

fn labelled(label: &'static str, input: Input, cx: &App) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .gap(px(5.))
        .child(div().text_size(px(size::SMALL)).text_color(theme(cx).text_2).child(label))
        .child(input)
}

fn note(text: impl Into<SharedString>, color: gpui::Hsla) -> impl IntoElement {
    div().text_size(px(size::SMALL)).text_color(color).child(text.into())
}

impl Render for SignInView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx).clone();
        let form = form_for(Session::phase(cx));
        let body = match form {
            Form::SignIn => self.sign_in_form(cx).into_any_element(),
            Form::NewPassword => self.new_password_form(cx).into_any_element(),
            Form::AppKey => self.app_key_form(cx).into_any_element(),
            Form::Waiting => note("Signing in…", t.muted).into_any_element(),
        };
        div().size_full().flex().items_center().justify_center().bg(t.bg).child(
            div()
                .w(px(CARD_WIDTH))
                .bg(t.bg_2)
                .border_1()
                .border_color(t.border)
                .rounded(px(14.))
                .p(px(24.))
                .flex()
                .flex_col()
                .gap(px(18.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .child(div().size(px(28.)).rounded(px(8.)).bg(t.accent))
                        .child(div().text_size(px(16.)).font_weight(FontWeight::BOLD).text_color(t.text).child("AgentHub")),
                )
                .child(body),
        )
    }
}
