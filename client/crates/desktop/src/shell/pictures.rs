//! `--shell-pictures <dir>`: renders the sign-in page, the forced password change, Settings and the notification
//! list with made-up content and saves a picture of each, plus the tray icons as drawn. Everything runs on gpui's
//! headless platform with Metal rendering offscreen: no window, Dock icon or tray icon appears, and nothing asks for
//! a permission. The client is offline (its server is under `.invalid`, which never resolves) and its data lives in
//! a temporary folder.

use std::{path::Path, sync::Arc};

use agenthub_core::{
    Client, ClientConfig,
    api::{Meta, Notification, NotificationStatus, Role, User},
};
use gpui::{AnyView, App, AppContext, HeadlessAppContext, Window, px, size};

use super::{
    AppData, Presence, SecretsLocation, Session, inbox::NotificationsPage, preferences::Preferences, secrets, session, settings,
    settings::SettingsPage, signin::SignInView,
};
use crate::theme::Mode;

const SERVER: &str = "https://agenthub.example.invalid/";

#[derive(Debug, thiserror::Error)]
pub enum PictureError {
    #[error("offscreen rendering: {0}")]
    Render(String),
    #[error("saving {path}: {message}")]
    Save { path: String, message: String },
}

pub fn run(dir: &Path) -> Result<(), PictureError> {
    let data_dir = std::env::temp_dir().join(format!("agenthub-shell-pictures-{}", std::process::id()));
    let text_system = gpui_platform::current_platform(true).text_system();
    let mut cx = HeadlessAppContext::with_platform(text_system, Arc::new(()), gpui_platform::current_headless_renderer);
    let result = take_pictures(&mut cx, &data_dir, dir);
    let _ = std::fs::remove_dir_all(&data_dir);
    result
}

fn take_pictures(cx: &mut HeadlessAppContext, data_dir: &Path, dir: &Path) -> Result<(), PictureError> {
    save_tray_icons(dir)?;
    let client = cx.update(|cx| {
        install_made_up_globals(data_dir, cx);
        offline_client(data_dir, cx)
    })?;
    for mode in [Mode::Light, Mode::Dark] {
        cx.update(|cx| crate::theme::set_mode(mode, cx));
        let suffix = match mode {
            Mode::Light => "light",
            Mode::Dark => "dark",
        };
        cx.update(|cx| Session::show_for_pictures(session::Phase::SignedOut(session::SignedOutReason::NotSignedIn), 0, cx));
        snap(cx, (560., 620.), &dir.join(format!("shell-sign-in-{suffix}.png")), |window, cx| {
            let view = cx.new(|cx| SignInView::new(window, cx));
            view.update(cx, |view, cx| view.fill_for_pictures("http://192.168.77.20:3000", "sam", window, cx));
            view.into()
        })?;
        snap(cx, (560., 760.), &dir.join(format!("shell-sign-in-app-key-{suffix}.png")), |window, cx| {
            let view = cx.new(|cx| SignInView::new(window, cx));
            view.update(cx, |view, cx| {
                view.fill_for_pictures("https://agenthub.example.invalid", "sam", window, cx);
                view.show_challenge_for_pictures(cx);
            });
            view.into()
        })?;
        let phase = session::Phase::MustChangePassword { client: client.clone(), user: user(true) };
        cx.update(|cx| Session::show_for_pictures(phase, 0, cx));
        snap(cx, (560., 620.), &dir.join(format!("shell-new-password-{suffix}.png")), |window, cx| {
            cx.new(|cx| SignInView::new(window, cx)).into()
        })?;
        let phase = session::Phase::SignedIn { client: client.clone(), user: Some(user(false)), meta: Some(meta()) };
        cx.update(|cx| Session::show_for_pictures(phase, 2, cx));
        snap(cx, (760., 880.), &dir.join(format!("shell-settings-{suffix}.png")), |window, cx| {
            cx.new(|cx| SettingsPage::new(window, cx)).into()
        })?;
        snap(cx, (820., 640.), &dir.join(format!("shell-notifications-{suffix}.png")), |_, cx| {
            cx.new(|cx| NotificationsPage::with_items(made_up_notifications(), cx)).into()
        })?;
    }
    Ok(())
}

fn render(e: impl std::fmt::Display) -> PictureError {
    PictureError::Render(format!("{e:#}"))
}

/// Renders `build` in an offscreen window of `width` × `height` and saves it as `path`.
fn snap(
    cx: &mut HeadlessAppContext,
    (width, height): (f32, f32),
    path: &Path,
    build: impl FnOnce(&mut Window, &mut App) -> AnyView,
) -> Result<(), PictureError> {
    let window = cx
        .open_window(size(px(width), px(height)), |window, cx| {
            let view = build(window, cx);
            cx.new(|cx| gpui_component::Root::new(view, window, cx))
        })
        .map_err(render)?;
    cx.run_until_parked();
    cx.update_window(window.into(), |_, window, cx| window.draw(cx).clear(cx)).map_err(render)?;
    let image = cx.capture_screenshot(window.into()).map_err(render)?;
    image.save(path).map_err(|e| PictureError::Save { path: path.display().to_string(), message: e.to_string() })?;
    cx.update_window(window.into(), |_, window, _| window.remove_window()).map_err(render)?;
    println!("saved {}", path.display());
    Ok(())
}

fn install_made_up_globals(data_dir: &Path, cx: &mut App) {
    gpui_component::init(cx);
    crate::app::shortcut::show_for_pictures(crate::app::shortcut::default_hotkey(), cx);
    let mut preferences = Preferences::default();
    preferences.device.name = "Studio Mac".into();
    preferences.server = Some(SERVER.parse().expect("a valid address"));
    cx.set_global(AppData { dir: data_dir.to_owned(), secrets: SecretsLocation::Files, preferences, presence: Presence::Headless });
    settings::apply_theme(cx);
    Session::install(cx);
}

fn offline_client(data_dir: &Path, cx: &mut App) -> Result<Client, PictureError> {
    let server: url::Url = SERVER.parse().expect("a valid address");
    let device = session::device_info(&cx.global::<AppData>().preferences.device);
    let mut config = ClientConfig::new(server.clone(), data_dir.join("client"), device);
    config.secrets = Some(secrets::store_for(&server, Some(&data_dir.join("secrets"))));
    Client::new(config, |_| {}).map_err(|e| PictureError::Render(e.to_string()))
}

fn save_tray_icons(dir: &Path) -> Result<(), PictureError> {
    let icons = [("shell-tray-mac-glyph", super::icon::glyph(36)), ("shell-tray-windows", super::icon::color_mark(32, false)), (
        "shell-tray-windows-unread",
        super::icon::color_mark(32, true),
    )];
    for (name, picture) in icons {
        let path = dir.join(format!("{name}.png"));
        image::save_buffer(&path, &picture.rgba, picture.size, picture.size, image::ExtendedColorType::Rgba8)
            .map_err(|e| PictureError::Save { path: path.display().to_string(), message: e.to_string() })?;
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
        revision: Default::default(),
    };
    vec![
        item("n1", "question", "Garden planner", "Should the tomatoes go in the raised bed or in pots on the balcony?", Some("c1"), true),
        item("n2", "house", "House", "A new version of the house is ready: the kitchen got a second shelf.", None, true),
        item("n3", "question", "Trip to the coast", "Which of the three campsites should I book for Friday?", Some("c2"), false),
    ]
}
