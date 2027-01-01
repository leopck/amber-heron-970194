//! Everything around the conversations: signing in, the House and Access web views, the menu-bar/tray icon,
//! notifications and settings. `crate::app` calls [`start_with`] once; the rest follows [`Session`].

pub mod access;
pub mod address;
pub mod autostart;
pub mod house;
pub mod icon;
pub mod idle;
pub mod inbox;
#[cfg(debug_assertions)]
pub mod live_test;
pub mod login;
pub mod notifications;
pub mod notify;
pub mod power;
#[cfg(feature = "window-pictures")]
pub mod pictures;
pub mod preferences;
#[cfg(windows)]
mod registry;
pub mod secrets;
pub mod session;
pub mod settings;
pub mod signin;
pub mod single_instance;
#[cfg(windows)]
mod title_bar;
pub mod tray;
#[cfg(target_os = "macos")]
mod web_cookies;
pub mod webview;

use std::{path::PathBuf, rc::Rc};

use agenthub_core::{ConnectionState, Event, TurnChange};
use gpui::{App, AsyncApp, Global, Task};
use url::Url;

use login::LoginError;
use preferences::{DevicePreferences, Preferences};
pub use session::{Session, SignInAttempt};
use session::ClientId;
use tray::TrayAction;

/// The app's own folder below the system's application-data folder.
const APP_DIR: &str = "AgentHub";

/// How the app was started.
#[derive(Clone, Debug, Default)]
pub struct Options {
    /// `--data-dir`: keep everything there, the login too (in owner-only files instead of the Keychain or
    /// Credential Manager). For development and tests.
    pub data_dir: Option<PathBuf>,
    /// `--background`: started at sign-in on Windows; stay in the tray.
    pub background: bool,
    /// `--close-windows-after <seconds>`: closes every window after that time, as the person closing them would,
    /// to measure the app idling in the menu bar or notification area.
    pub close_windows_after: Option<std::time::Duration>,
    pub presence: Presence,
}

/// How much of the desktop the app takes part in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Presence {
    /// Tray icon, system notifications, Dock changes and this computer's devices part.
    #[default]
    Desktop,
    /// None of these: nothing shows outside the app's own windows and nothing can ask for a permission. For
    /// tests that run the app on gpui's headless platform.
    Headless,
}

/// Whether the main window should open now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Start {
    OpenWindow,
    Background,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SecretsLocation {
    /// The Keychain on the Mac, Credential Manager on Windows.
    System,
    /// Owner-only files in the data directory.
    Files,
}

/// Where the app keeps its things, and the preferences kept there.
pub struct AppData {
    pub dir: PathBuf,
    pub secrets: SecretsLocation,
    pub preferences: Preferences,
    pub presence: Presence,
}

impl Global for AppData {}

impl AppData {
    fn secret_files_dir(&self) -> Option<PathBuf> {
        match self.secrets {
            SecretsLocation::System => None,
            SecretsLocation::Files => Some(self.dir.join("secrets")),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum StartError {
    #[error("this system has no folder for application data")]
    NoDataDir,
    #[error(transparent)]
    Preferences(#[from] preferences::PreferencesError),
}

/// Loads the preferences and applies the theme, restores the saved login, and installs the tray icon and
/// notifications. Call once, after `gpui_component::init`.
pub fn start_with(cx: &mut App, options: Options) -> Result<Start, StartError> {
    let data = app_data(&options)?;
    cx.set_global(data);
    settings::apply_theme(cx);
    Session::install(cx);
    if options.presence == Presence::Desktop {
        join_desktop(cx);
    }
    session::restore_saved(on_event, cx);
    if let Some(delay) = options.close_windows_after {
        idle::close_windows_after(delay, cx);
    }
    let in_background = options.background || (options.presence == Presence::Desktop && launched_at_login());
    Ok(if in_background { Start::Background } else { Start::OpenWindow })
}

/// Whether the app shows itself outside its windows (tray, alerts, badge); see [`Presence`].
fn on_desktop(cx: &App) -> bool {
    cx.global::<AppData>().presence == Presence::Desktop
}

/// The tray icon, system notifications and the Dock's following of the windows.
fn join_desktop(cx: &mut App) {
    #[cfg(windows)]
    title_bar::install(cx);
    idle::install(cx);
    power::install(cx);
    if let Err(e) = tray::install(on_tray_action, cx) {
        log::error!("the menu-bar icon is not available: {e}");
    }
    if let Err(e) = notify::install(notifications::open, cx) {
        log::info!("{e}");
    }
    cx.observe_global::<Session>(show_unread).detach();
}

#[cfg(target_os = "macos")]
fn launched_at_login() -> bool {
    autostart::launched_at_login()
}

/// Windows passes `--background` instead.
#[cfg(not(target_os = "macos"))]
fn launched_at_login() -> bool {
    false
}

fn app_data(options: &Options) -> Result<AppData, StartError> {
    let (dir, secrets) = match &options.data_dir {
        Some(dir) => (dir.clone(), SecretsLocation::Files),
        None => (dirs::data_dir().ok_or(StartError::NoDataDir)?.join(APP_DIR), SecretsLocation::System),
    };
    let preferences = Preferences::load(&dir)?;
    Ok(AppData { dir, secrets, preferences, presence: options.presence })
}

/// Changes the preferences and saves them off the UI thread.
pub fn update_preferences(cx: &mut App, change: impl FnOnce(&mut Preferences)) {
    let data = cx.global_mut::<AppData>();
    change(&mut data.preferences);
    let (preferences, dir) = (data.preferences.clone(), data.dir.clone());
    cx.background_executor()
        .spawn(async move {
            if let Err(e) = preferences.save(&dir) {
                log::error!("{e}");
            }
        })
        .detach();
}

/// Signs in. When Cloudflare Access stands in front of the server, its login opens first and the sign-in is tried
/// once more afterwards.
pub fn sign_in(attempt: SignInAttempt, cx: &mut App) -> Task<Result<(), LoginError>> {
    let first = session::sign_in(attempt.clone(), on_event, cx);
    cx.spawn(async move |cx: &mut AsyncApp| {
        let (client, login_url) = match first.await {
            Err(session::SignInFailure { client: Some(client), error: LoginError::NeedsAccessLogin(url) }) => (client, url),
            other => return other.map_err(|failure| failure.error),
        };
        cx.update(|cx| access::log_in(client, login_url, cx)).await.map_err(|e| LoginError::Refused(e.to_string()))?;
        cx.update(|cx| session::sign_in(attempt, on_event, cx)).await.map_err(|failure| failure.error)
    })
}

/// `--access-login <server> <login-url>` (debug builds): runs the Cloudflare Access login window on `login_url`
/// for `server`, prints whether the client kept a cookie (never its value), and quits.
#[cfg(debug_assertions)]
pub fn try_access_login(server: Url, login_url: Url, cx: &mut App) {
    let started = session::start_client(server, on_event, cx);
    cx.spawn(async move |cx: &mut AsyncApp| {
        let outcome = match started.await {
            Ok((_, client)) => {
                let result = cx.update(|cx| access::log_in(client.clone(), login_url, cx)).await;
                let kept = client.web_cookies().iter().any(|c| c.name == "CF_Authorization");
                format!("access login: {result:?}; CF_Authorization kept by the client: {kept}; windows open: {}", cx.update(|cx| cx.windows().len()))
            }
            Err(e) => format!("access login: {e}"),
        };
        println!("{outcome}");
        cx.update(|cx| cx.quit());
    })
    .detach();
}

fn remember_server(server: Url, cx: &mut App) {
    update_preferences(cx, |p| p.server = Some(server));
}

fn device_settings(device: &DevicePreferences) -> crate::devices::DeviceSettings {
    crate::devices::DeviceSettings {
        id: device.id.clone(),
        name: device.name.clone(),
        allow_control: device.allow_control,
        allow_agents: device.allow_agents,
    }
}

fn save_device_settings(settings: &crate::devices::DeviceSettings, cx: &mut App) {
    let device = DevicePreferences {
        id: settings.id.clone(),
        name: settings.name.clone(),
        allow_control: settings.allow_control,
        allow_agents: settings.allow_agents,
    };
    update_preferences(cx, |p| p.device = device);
}

/// Called once the session holds a signed-in client.
fn signed_in(cx: &mut App) {
    notifications::signed_in(cx);
    let data = cx.global::<AppData>();
    if data.presence == Presence::Headless {
        return;
    }
    let settings = device_settings(&data.preferences.device);
    let Some(client) = Session::client(cx) else { return };
    crate::devices::init(client, settings, Rc::new(save_device_settings), cx);
    power::signed_in(cx);
}

/// Called before the session lets go of its client.
fn signing_out(cx: &mut App) {
    crate::devices::stop_everything(cx);
    house::close(cx);
}

/// Every event of the current client, on the UI thread, in the order the client sent them.
fn on_event(id: ClientId, event: Event, cx: &mut App) {
    if !Session::is_current(id, cx) {
        return;
    }
    if let Event::Connection(state) = &event {
        Session::set_connection(Some(state.clone()), cx);
    }
    crate::devices::on_event(&event, cx);
    crate::chat::on_event(&event, cx);
    match &event {
        Event::SignedOut => session::ended_by_server(cx),
        Event::Connection(ConnectionState::Online) => {
            Session::set_cloudflare_challenge(None, cx);
            session::refresh_meta(cx);
        }
        Event::Connection(ConnectionState::CloudflareChallenge { app_key_sent }) => {
            Session::set_cloudflare_challenge(Some(*app_key_sent), cx)
        }
        Event::Connection(ConnectionState::NeedsAccessLogin { url }) => access_login_needed(url.clone(), cx),
        Event::Notification(notification) => notifications::arrived(notification, cx),
        Event::Turn { turn, change: TurnChange::Finished(status), .. } => notifications::turn_finished(turn, status, cx),
        _ => {}
    }
}

/// Cloudflare Access wants a new login while signed in (its cookie ran out).
fn access_login_needed(url: Url, cx: &mut App) {
    let Some(client) = Session::client(cx) else { return };
    cx.spawn(async move |cx: &mut AsyncApp| {
        if let Err(e) = cx.update(|cx| access::log_in(client, url, cx)).await {
            log::error!("{e}");
        }
    })
    .detach();
}

fn on_tray_action(action: TrayAction, cx: &mut App) {
    match action {
        TrayAction::Open => crate::app::open_main_window(cx),
        TrayAction::Assistant => crate::app::shell::DevicesHooks::toggle_assistant(cx),
        TrayAction::StopSharing => crate::devices::stop_everything(cx),
        TrayAction::Quit => cx.quit(),
    }
}

fn show_unread(cx: &mut App) {
    let unread = Session::unread(cx);
    tray::show_unread(unread, cx);
    #[cfg(target_os = "macos")]
    notify::set_badge(unread);
}
