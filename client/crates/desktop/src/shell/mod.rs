//! Everything around the conversations: signing in, the House and Access web views, the menu-bar/tray icon,
//! notifications and settings. `crate::app` calls [`start_with`] once; the rest follows [`Session`].

pub mod access;
pub mod address;
pub mod icon;
pub mod login;
pub mod preferences;
pub mod secrets;
pub mod session;
pub mod signin;
pub mod tray;
pub mod webview;

use std::path::PathBuf;

use agenthub_core::{ConnectionState, Event};
use gpui::{App, AsyncApp, Global, Task};
use url::Url;

use login::LoginError;
use preferences::Preferences;
pub use session::Session;
use session::ClientId;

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

/// Loads the preferences, restores the saved login and installs the tray icon and notifications.
pub fn start_with(cx: &mut App, options: Options) -> Result<Start, StartError> {
    let data = app_data(&options)?;
    cx.set_global(data);
    Session::install(cx);
    session::restore_saved(on_event, cx);
    Ok(if options.background { Start::Background } else { Start::OpenWindow })
}

fn app_data(options: &Options) -> Result<AppData, StartError> {
    let (dir, secrets) = match &options.data_dir {
        Some(dir) => (dir.clone(), SecretsLocation::Files),
        None => (dirs::data_dir().ok_or(StartError::NoDataDir)?.join(APP_DIR), SecretsLocation::System),
    };
    let preferences = Preferences::load(&dir)?;
    Ok(AppData { dir, secrets, preferences })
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

/// Signs in to `server`. When Cloudflare Access stands in front of it, its login opens first and the sign-in is
/// tried once more afterwards.
pub fn sign_in(server: Url, username: String, password: String, cx: &mut App) -> Task<Result<(), LoginError>> {
    let first = session::sign_in(server.clone(), username.clone(), password.clone(), on_event, cx);
    cx.spawn(async move |cx: &mut AsyncApp| {
        let (client, login_url) = match first.await {
            Err(session::SignInFailure { client: Some(client), error: LoginError::NeedsAccessLogin(url) }) => (client, url),
            other => return other.map_err(|failure| failure.error),
        };
        cx.update(|cx| access::log_in(client, login_url, cx)).await.map_err(|e| LoginError::Refused(e.to_string()))?;
        cx.update(|cx| session::sign_in(server, username, password, on_event, cx)).await.map_err(|failure| failure.error)
    })
}

fn remember_server(server: Url, cx: &mut App) {
    update_preferences(cx, |p| p.server = Some(server));
}

/// Called once the session holds a signed-in client.
fn signed_in(_cx: &mut App) {}

/// Called before the session lets go of its client.
fn signing_out(_cx: &mut App) {}

/// Every event of the current client, on the UI thread, in the order the client sent them.
fn on_event(id: ClientId, event: Event, cx: &mut App) {
    if !Session::is_current(id, cx) {
        return;
    }
    match &event {
        Event::SignedOut => session::ended_by_server(cx),
        Event::Connection(ConnectionState::Online) => session::refresh_meta(cx),
        _ => {}
    }
}
