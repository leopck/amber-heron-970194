//! `--shell-pictures <dir>`: opens the sign-in page, the forced password change, Settings and the notification list
//! with made-up content (no server: the client points at a closed port, its data lives in a temporary folder) and
//! saves a picture of each window, rendered by gpui from the window itself. Also the tray icons as drawn. Exits when
//! done.

use std::{path::PathBuf, time::Duration};

use agenthub_core::{
    Client, ClientConfig,
    api::{Meta, Notification, NotificationStatus, Role, User},
};
use gpui::{AnyView, AnyWindowHandle, App, AppContext, AsyncApp, Bounds, Window, WindowBounds, WindowOptions, px, size};

use super::{
    AppData, SecretsLocation, Session, inbox::NotificationsPage, preferences::Preferences, secrets, session, settings,
    settings::SettingsPage, signin::SignInView,
};
use crate::{pictures::Pictures, theme::Mode};

/// Long enough for a window to open and draw its first frames.
const SETTLE: Duration = Duration::from_millis(1500);
/// Nothing listens there, so the made-up client stays offline.
const CLOSED_PORT: &str = "http://127.0.0.1:9/";
const SERVER: &str = "https://agenthub.example.invalid/";

pub fn run(dir: PathBuf, cx: &mut App) {
    let data_dir = std::env::temp_dir().join(format!("agenthub-shell-pictures-{}", std::process::id()));
    let pictures = Pictures::into_dir(dir.clone());
    cx.spawn(async move |cx: &mut AsyncApp| {
        let saved = take_pictures(&data_dir, &dir, &pictures, cx).await;
        let _ = std::fs::remove_dir_all(&data_dir);
        if let Err(e) = saved {
            eprintln!("agenthub --shell-pictures: {e}");
            std::process::exit(2);
        }
        std::process::exit(0);
    })
    .detach();
}

async fn take_pictures(data_dir: &std::path::Path, dir: &std::path::Path, pictures: &Pictures, cx: &mut AsyncApp) -> Result<(), String> {
    cx.update(|cx| install_made_up_globals(data_dir, cx));
    save_tray_icons(dir)?;
    for mode in [Mode::Light, Mode::Dark] {
        cx.update(|cx| crate::theme::set_mode(mode, cx));
        let suffix = match mode {
            Mode::Light => "light",
            Mode::Dark => "dark",
        };
        cx.update(|cx| Session::show_for_pictures(session::Phase::SignedOut(session::SignedOutReason::NotSignedIn), 0, cx));
        let sign_in = open(560., 620., |window, cx| {
            let view = cx.new(|cx| SignInView::new(window, cx));
            view.update(cx, |view, cx| view.fill_for_pictures("http://192.168.77.20:3000", "sam", window, cx));
            view.into()
        }, cx)
        .await?;
        snap(sign_in, &format!("shell-sign-in-{suffix}"), pictures, cx).await?;

        let client = cx.update(|cx| offline_client(data_dir, cx))?;
        cx.update(|cx| {
            Session::show_for_pictures(session::Phase::MustChangePassword { client: client.clone(), user: user(true) }, 0, cx)
        });
        let password = open(560., 620., |window, cx| cx.new(|cx| SignInView::new(window, cx)).into(), cx).await?;
        snap(password, &format!("shell-new-password-{suffix}"), pictures, cx).await?;

        cx.update(|cx| {
            let phase = session::Phase::SignedIn { client: client.clone(), user: Some(user(false)), meta: Some(meta()) };
            Session::show_for_pictures(phase, 2, cx)
        });
        let settings = open(760., 880., |window, cx| cx.new(|cx| SettingsPage::new(window, cx)).into(), cx).await?;
        snap(settings, &format!("shell-settings-{suffix}"), pictures, cx).await?;
        let inbox =
            open(820., 640., |_, cx| cx.new(|cx| NotificationsPage::with_items(made_up_notifications(), cx)).into(), cx).await?;
        snap(inbox, &format!("shell-notifications-{suffix}"), pictures, cx).await?;
    }
    Ok(())
}

fn install_made_up_globals(data_dir: &std::path::Path, cx: &mut App) {
    gpui_component::init(cx);
    let mut preferences = Preferences::default();
    preferences.device.name = "Studio Mac".into();
    preferences.server = Some(SERVER.parse().expect("a valid address"));
    cx.set_global(AppData { dir: data_dir.to_owned(), secrets: SecretsLocation::Files, preferences });
    settings::apply_theme(cx);
    Session::install(cx);
}

fn offline_client(data_dir: &std::path::Path, cx: &mut App) -> Result<Client, String> {
    let server: url::Url = CLOSED_PORT.parse().expect("a valid address");
    let device = session::device_info(&cx.global::<AppData>().preferences.device);
    let mut config = ClientConfig::new(server.clone(), data_dir.join("client"), device);
    config.secrets = Some(secrets::store_for(&server, Some(&data_dir.join("secrets"))));
    Client::new(config, |_| {}).map_err(|e| e.to_string())
}

async fn open(
    width: f32,
    height: f32,
    build: impl FnOnce(&mut Window, &mut App) -> AnyView + 'static,
    cx: &mut AsyncApp,
) -> Result<AnyWindowHandle, String> {
    let opening = cx.update(|cx| {
        let bounds = Bounds::centered(None, size(px(width), px(height)), cx);
        let options = WindowOptions { window_bounds: Some(WindowBounds::Windowed(bounds)), focus: false, ..Default::default() };
        cx.open_window(options, move |window, cx| {
            let view = build(window, cx);
            cx.new(|cx| gpui_component::Root::new(view, window, cx))
        })
    });
    opening.await.map(Into::into).map_err(|e| format!("{e:#}"))
}

/// Waits for the window to draw, saves it and closes it.
async fn snap(window: AnyWindowHandle, name: &str, pictures: &Pictures, cx: &mut AsyncApp) -> Result<(), String> {
    cx.background_executor().timer(SETTLE).await;
    window
        .update(cx, |_, window, _| pictures.save(window, name))
        .map_err(|e| format!("{name}: {e:#}"))?
        .map_err(|e| format!("{name}: {e}"))?;
    window.update(cx, |_, window, _| window.remove_window()).map_err(|e| format!("{name}: {e:#}"))
}

fn save_tray_icons(dir: &std::path::Path) -> Result<(), String> {
    let icons = [("shell-tray-mac-glyph", super::icon::glyph(36)), ("shell-tray-windows", super::icon::color_mark(32, false)), (
        "shell-tray-windows-unread",
        super::icon::color_mark(32, true),
    )];
    for (name, picture) in icons {
        let path = dir.join(format!("{name}.png"));
        image::save_buffer(&path, &picture.rgba, picture.size, picture.size, image::ExtendedColorType::Rgba8)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        println!("saved {}", path.display());
    }
    Ok(())
}

fn user(must_change_password: bool) -> User {
    User {
        id: "u-sam".into(),
        username: "sam".into(),
        display_name: "Sam Rivera".into(),
        role: Role::Member,
        timezone: "Europe/Berlin".into(),
        must_change_password,
    }
}

fn meta() -> Meta {
    Meta {
        needs_setup: false,
        user: Some(user(false)),
        accounts: Vec::new(),
        site_name: None,
        house: true,
        unread_notifications: 2,
    }
}

fn made_up_notifications() -> Vec<Notification> {
    let item = |id: &str, kind: &str, title: &str, body: &str, conversation: Option<&str>, unread: bool| Notification {
        id: id.into(),
        kind: kind.into(),
        title: title.into(),
        body: body.into(),
        project_id: Some("p-garden".into()),
        conversation_id: conversation.map(Into::into),
        turn_id: None,
        status: if unread { NotificationStatus::Unread } else { NotificationStatus::Answered },
        created_at: 0,
    };
    vec![
        item("n1", "question", "Garden planner", "Should the tomatoes go in the raised bed or in pots on the balcony?", Some("c1"), true),
        item("n2", "house", "House", "A new version of the house is ready: the kitchen got a second shelf.", None, true),
        item("n3", "question", "Trip to the coast", "Which of the three campsites should I book for Friday?", Some("c2"), false),
    ]
}
