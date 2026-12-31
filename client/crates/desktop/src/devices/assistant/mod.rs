//! The live assistant (docs/DEVICES.md): the person tells an agent what to do on one of their devices, watches each
//! step, corrects it while it works and stops it at any time.
pub mod bar;
pub mod model;
pub mod summary;

use agenthub_core::api::Account;
use agenthub_core::{AssistEvent, Client};
use gpui::{AnyWindowHandle, App, Context};

use model::{Phase, Session};

/// Providers whose accounts can work live: Claude Code, and OpenAI-compatible endpoints (server/src/assist.js).
const LIVE_PROVIDERS: [&str; 2] = ["claude", "deepinfra"];

pub struct AssistantState {
    client: Client,
    pub session: Session,
    /// The device it works on; `None` until the person picks one or the bar picks a default.
    pub device: Option<String>,
    /// `None`: the server picks the first account that can work live.
    pub account: Option<String>,
    pub accounts: Vec<Account>,
    /// Stop was pressed before the server said the session's id.
    stop_when_started: bool,
    bar: Option<AnyWindowHandle>,
}

impl AssistantState {
    pub fn new(client: Client) -> Self {
        Self { client, session: Session::default(), device: None, account: None, accounts: Vec::new(), stop_when_started: false, bar: None }
    }

    pub fn event(&mut self, assist: &str, event: AssistEvent, cx: &mut Context<Self>) {
        self.session.event(assist, event);
        cx.notify();
    }

    /// The first instruction starts a session; later ones are said to it, as corrections while it works.
    pub fn send(&mut self, text: &str, cx: &mut Context<Self>) {
        if self.session.is_running() {
            match self.session.say(text) {
                Ok((id, text)) => {
                    if let Err(e) = self.client.assist_say(&id, &text) {
                        self.session.problem(format!("Not sent: {e}"));
                    }
                }
                Err(e) => self.session.problem(e.to_string()),
            }
            cx.notify();
            return;
        }
        let Some(device) = self.device.clone() else {
            self.session.problem("Choose a device first".to_owned());
            cx.notify();
            return;
        };
        let text = match self.session.begin(text) {
            Ok(text) => text,
            Err(e) => {
                self.session.problem(e.to_string());
                cx.notify();
                return;
            }
        };
        self.stop_when_started = false;
        let (client, account) = (self.client.clone(), self.account.clone());
        cx.spawn(async move |this, cx| {
            let started = client.assist_start(&device, account.as_deref(), None, &text).await;
            this.update(cx, |this, cx| this.start_answered(started, cx)).ok();
        })
        .detach();
        cx.notify();
    }

    fn start_answered(&mut self, started: agenthub_core::Result<String>, cx: &mut Context<Self>) {
        match started {
            Ok(id) => {
                self.session.started(id.clone());
                if std::mem::take(&mut self.stop_when_started) {
                    self.stop_session(&id);
                }
            }
            Err(e) => self.session.start_failed(e.to_string()),
        }
        cx.notify();
    }

    pub fn stop(&mut self, cx: &mut Context<Self>) {
        match (self.session.phase(), self.session.id().map(str::to_owned)) {
            (Phase::Starting, None) => self.stop_when_started = true,
            (Phase::Working | Phase::Listening | Phase::Starting, Some(id)) => self.stop_session(&id),
            _ => {}
        }
        cx.notify();
    }

    fn stop_session(&mut self, id: &str) {
        if let Err(e) = self.client.assist_stop(id) {
            self.session.problem(format!("Could not stop: {e}"));
        }
    }

    pub fn load_accounts(&self, cx: &mut Context<Self>) {
        let client = self.client.clone();
        cx.spawn(async move |this, cx| {
            match client.accounts().await {
                Ok(accounts) => {
                    let live = accounts.into_iter().filter(|a| LIVE_PROVIDERS.contains(&a.provider.as_str())).collect();
                    this.update(cx, |this, cx| {
                        this.accounts = live;
                        cx.notify();
                    })
                    .ok();
                }
                Err(e) => log::warn!("the accounts for the assistant could not be read: {e}"),
            }
        })
        .detach();
    }

    pub fn bar(&self) -> Option<AnyWindowHandle> {
        self.bar
    }

    pub fn set_bar(&mut self, bar: Option<AnyWindowHandle>) {
        self.bar = bar;
    }

    pub fn close_bar(&mut self, cx: &mut App) {
        if let Some(bar) = self.bar.take() {
            bar.update(cx, |_, window, _| window.remove_window()).ok();
        }
    }
}
