//! The app: start-up, its main window, the slot the devices slice fills, and the global shortcut.
pub mod shell;
pub mod shortcut;
#[cfg(all(debug_assertions, feature = "window-pictures"))]
pub mod tour;

use std::path::PathBuf;

use gpui::{App, AppContext, Bounds, Global, QuitMode, WindowBounds, WindowHandle, WindowOptions, px, size};
use gpui_component::Root;
#[cfg(debug_assertions)]
use url::Url;

use crate::theme::{self, Mode};

/// The window title and, where the system uses one, the application id.
const APP_NAME: &str = "AgentHub";
const WINDOW_WIDTH: f32 = 1280.0;
const WINDOW_HEIGHT: f32 = 860.0;

/// How the app was started from the command line.
#[derive(Clone, Debug, Default)]
pub struct Options {
    /// `--data-dir`: keep everything, the login too, in this folder.
    pub data_dir: Option<PathBuf>,
    /// `--background`: started at sign-in; stays in the tray.
    pub background: bool,
    /// `--close-windows-after <seconds>`: closes every window after that time, to measure the app idling.
    pub close_windows_after: Option<std::time::Duration>,
    /// `--sign-in <server> <user>`: signs in at start with the password in `AGENTHUB_PASSWORD`.
    #[cfg(debug_assertions)]
    pub sign_in: Option<SignIn>,
    /// `--access-login <server> <login-url>`: only tries the Cloudflare Access login, then quits.
    #[cfg(debug_assertions)]
    pub access_login: Option<(Url, Url)>,
    /// `--tour-on-screen <dir>`: the end-to-end tour in the real window (see [`tour`]).
    #[cfg(all(debug_assertions, feature = "window-pictures"))]
    pub tour: Option<tour::TourOptions>,
}

/// A sign-in done at start instead of through the window, for development and end-to-end runs.
#[cfg(debug_assertions)]
#[derive(Clone, Debug)]
pub struct SignIn {
    pub server: Url,
    pub username: String,
    pub password: String,
}

/// The open main window, so a second "open" brings it to the front.
struct MainWindow(WindowHandle<Root>);

impl Global for MainWindow {}

/// A conversation to show once the main window, being opened, is there.
pub struct PendingConversation(pub String);

impl Global for PendingConversation {}

/// `instance`: this process's claim to be the person's only AgentHub, when it could be made.
pub fn run(options: Options, instance: Option<crate::shell::single_instance::First>, cx: &mut App) {
    gpui_component::init(cx);
    theme::set_mode(Mode::from_appearance(cx.window_appearance()), cx);
    // Closing the window keeps AgentHub running (notifications, devices, the shortcut); Quit ends it.
    cx.set_quit_mode(QuitMode::Explicit);
    crate::chat::view::bind_keys(cx);
    let shell_options = crate::shell::Options {
        data_dir: options.data_dir.clone(),
        background: options.background,
        close_windows_after: options.close_windows_after,
        ..Default::default()
    };
    let start = crate::shell::start_with(cx, shell_options);
    if let Some(first) = instance {
        first.watch(cx);
    }
    cx.observe_global::<crate::shell::Session>(|cx| {
        crate::chat::library::sync_with_session(cx);
    })
    .detach();
    let hotkey = crate::shell::settings::assistant_shortcut(cx).unwrap_or_else(shortcut::default_hotkey);
    if let Err(e) = shortcut::install(hotkey, cx) {
        log::error!("the global shortcut is not available: {e}");
    }
    #[cfg(debug_assertions)]
    if let Some((server, login)) = options.access_login {
        crate::shell::try_access_login(server, login, cx);
        return;
    }
    #[cfg(debug_assertions)]
    if let Some(sign_in) = options.sign_in {
        sign_in_at_start(sign_in, cx);
    }
    #[cfg(all(debug_assertions, feature = "window-pictures"))]
    if let Some(tour) = options.tour {
        tour::start_on_screen(tour, cx);
    }
    match start {
        Ok(crate::shell::Start::Background) => {}
        Ok(crate::shell::Start::OpenWindow) => open_main_window(cx),
        Err(e) => {
            log::error!("{e}");
            open_main_window(cx);
        }
    }
}

#[cfg(debug_assertions)]
fn sign_in_at_start(sign_in: SignIn, cx: &mut App) {
    let signing_in = crate::shell::sign_in(
        crate::shell::SignInAttempt { server: sign_in.server, username: sign_in.username, password: sign_in.password, app_key: None },
        cx,
    );
    cx.spawn(async move |_| {
        if let Err(e) = signing_in.await {
            log::error!("signing in at start failed: {e}");
        }
    })
    .detach();
}

/// Brings the main window to the front, opening it when it is closed; also what clicking the Dock icon and the
/// tray's "Open" do.
pub fn open_main_window(cx: &mut App) {
    crate::shell::idle::showing_window(cx);
    if let Some(window) = cx.try_global::<MainWindow>().map(|w| w.0)
        && window.update(cx, |_, window, _| window.activate_window()).is_ok()
    {
        return;
    }
    let bounds = Bounds::centered(None, size(px(WINDOW_WIDTH), px(WINDOW_HEIGHT)), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(gpui::TitlebarOptions { title: Some(APP_NAME.into()), ..Default::default() }),
        app_id: Some(APP_NAME.to_owned()),
        focus: true,
        ..Default::default()
    };
    let opening = cx.open_window(options, |window, cx| {
        window
            .observe_window_appearance(|_, cx| crate::shell::settings::appearance_changed(cx))
            .detach();
        if let Some(handle) = window.window_handle().downcast::<Root>() {
            cx.set_global(MainWindow(handle));
        }
        let frame = cx.new(|cx| shell::Shell::new(window, cx));
        cx.new(|cx| Root::new(frame, window, cx))
    });
    cx.spawn(async move |_| {
        if let Err(e) = opening.await {
            log::error!("the main window could not be opened: {e:#}");
        }
    })
    .detach();
    cx.activate(true);
}

/// The id of the conversation the main window shows now; `None` without a main window or conversation on screen.
#[cfg(debug_assertions)]
pub fn shown_conversation(cx: &App) -> Option<String> {
    let window = cx.try_global::<MainWindow>()?.0;
    let root = window.read(cx).ok()?;
    let frame = root.view().clone().downcast::<shell::Shell>().ok()?;
    frame.read(cx).shown_conversation(cx)
}

/// Opens the main window on a conversation (a notification was clicked).
pub fn open_conversation(conversation_id: &str, cx: &mut App) {
    crate::shell::idle::showing_window(cx);
    let id = conversation_id.to_owned();
    if let Some(window) = cx.try_global::<MainWindow>().map(|w| w.0) {
        let shown = window.update(cx, |root, window, cx| {
            window.activate_window();
            if let Ok(frame) = root.view().clone().downcast::<shell::Shell>() {
                frame.update(cx, |frame, cx| frame.open_conversation(&id, window, cx));
            }
        });
        if shown.is_ok() {
            return;
        }
    }
    cx.set_global(PendingConversation(id));
    open_main_window(cx);
}
