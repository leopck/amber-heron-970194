//! `--device-pictures <dir>`: builds every devices window with made-up content (no server: the client points at a
//! closed port) in windows that are never shown, and saves a picture of each, rendered by gpui offscreen. Nothing
//! appears on the screen and the app never comes to the front. Exits when done.
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use agenthub_core::api::Device;
use agenthub_core::{AssistEvent, Capability, Client, ClientConfig, ConnectionState, DeviceInfo, Platform, PushRegistration, ScreenSize};
use agenthub_core::{SessionInfo, SessionKind};
use agenthub_device::{OsRect, Permission, Permissions, Question};
use gpui::{
    AnyView, AnyWindowHandle, App, AppContext, AsyncApp, Bounds, Entity, IntoElement, ParentElement, Render, Styled, Window, WindowBounds,
    WindowOptions, div, px, size,
};
use gpui_component::Root;

use super::hosting::question::Answer;
use super::hosting::windows::{IndicatorView, MarksView, QuestionView};
use super::hosting::OverlayState;
use super::screen::synthetic::{DesktopPainter, SyntheticScreen};
use super::state::{DevicesState, HostState, ThisComputer};
use super::assistant::bar::AssistantBar;
use super::screen::RemoteScreenView;
use super::{DeviceSettings, page};
use crate::pictures::Pictures;
use crate::theme::Mode;

const SETTLE: Duration = Duration::from_millis(1000);
const PAGE_SIZE: (f32, f32) = (900., 980.);
const SCREEN_WINDOW_SIZE: (f32, f32) = (960., 584.);
const BAR_SIZE: (f32, f32) = (660., 460.);
const FRAMES_SIZE: (f32, f32) = (1100., 620.);
const INDICATOR_SIZE: (f32, f32) = (620., 52.);
const QUESTION_SIZE: (f32, f32) = (520., 400.);
const THIS_ID: &str = "pictures-this-computer";
/// Nothing listens there, so the made-up client stays offline.
const CLOSED_PORT: &str = "http://127.0.0.1:9/";

/// This computer in the pictures: screen recording allowed, control not yet; asking does nothing.
struct ExampleComputer;

impl ThisComputer for ExampleComputer {
    fn permissions(&self) -> Permissions {
        Permissions { screen_capture: true, control: false }
    }

    fn request_permission(&self, _: Permission) {}

    fn reserve_shortcuts(&self, _: &[agenthub_device::KeyCombo]) {}
}

/// A question nobody answers: the pictures only show it.
struct Unanswered;

impl Answer for Unanswered {
    fn give(self: Box<Self>, _: bool) {}
}

pub fn run(dir: PathBuf, cx: &mut App) {
    // No Dock icon and no menu bar: the pictures never show anything.
    #[cfg(target_os = "macos")]
    cx.set_activation_policy(gpui::ActivationPolicy::Accessory);
    gpui_component::init(cx);
    crate::theme::set_mode(Mode::from_appearance(cx.window_appearance()), cx);
    let data_dir = std::env::temp_dir().join(format!("agenthub-device-pictures-{}", std::process::id()));
    let states = example_state(&data_dir, cx).and_then(|state| Ok((state, without_device_link(&data_dir.join("no-device-link"), cx)?)));
    let (state, no_link) = match states {
        Ok(states) => states,
        Err(e) => {
            eprintln!("agenthub --device-pictures: {e}");
            std::process::exit(2);
        }
    };
    let pictures = Pictures::into_dir(dir);
    cx.spawn(async move |cx| {
        let saved = match take_pictures(&state, &pictures, cx).await {
            Ok(()) => take_no_device_link_pictures(&no_link, &pictures, cx).await,
            Err(e) => Err(e),
        };
        let _ = std::fs::remove_dir_all(&data_dir);
        if let Err(e) = saved {
            eprintln!("agenthub --device-pictures: {e}");
            std::process::exit(2);
        }
        std::process::exit(0);
    })
    .detach();
}

fn example_state(data_dir: &std::path::Path, cx: &mut App) -> Result<Entity<DevicesState>, String> {
    let device = DeviceInfo {
        id: THIS_ID.into(),
        name: "Studio Mac".into(),
        platform: Platform::Mac,
        caps: vec![Capability::Screen, Capability::Input, Capability::Elements],
        allow_control: true,
        allow_agents: true,
        push: PushRegistration::Keep,
    };
    let closed_port = CLOSED_PORT.parse().map_err(|e| format!("{e}"))?;
    let client = Client::new(ClientConfig::new(closed_port, data_dir.to_path_buf(), device), |_| {}).map_err(|e| e.to_string())?;
    let overlay = cx.new(|_| OverlayState::default());
    let host = HostState::Ready(Arc::new(ExampleComputer));
    let settings = DeviceSettings { id: THIS_ID.into(), name: "Studio Mac".into(), allow_control: true, allow_agents: true };
    let state = cx.new(|cx| DevicesState::new(client, settings, Rc::new(|_, _| {}), host, overlay.clone(), cx));
    state.update(cx, |state, _| {
        state.devices = example_devices();
        state.connection = ConnectionState::Online;
        state.server_allows_control = true;
        state.permissions = Some(Permissions { screen_capture: true, control: false });
        state.hosting = vec![SessionInfo { id: 4, from: "Pixel 9".into(), kind: SessionKind::View }];
    });
    overlay.update(cx, |overlay, cx| {
        overlay.show("Save is here".into(), vec![OsRect { x: 640., y: 360., w: 120., h: 36. }], cx);
        overlay.set_sessions(
            vec![
                SessionInfo { id: 7, from: "Office PC".into(), kind: SessionKind::Control },
                SessionInfo { id: 12, from: "Agent".into(), kind: SessionKind::Agent },
            ],
            cx,
        );
        let act = Question::Act {
            device_sees: vec!["Press \u{201c}Send\u{201d} in Mail".into()],
            agent_says: Some("Sends the weekly report to the team".into()),
            steps_ran: false,
        };
        overlay.ask(&act, Box::new(Unanswered), cx);
    });
    example_assistant(&state, cx);
    Ok(state)
}

/// This computer signed in to a server from before devices: core reports the device link as unavailable.
fn without_device_link(data_dir: &std::path::Path, cx: &mut App) -> Result<Entity<DevicesState>, String> {
    let device = DeviceInfo {
        id: THIS_ID.into(),
        name: "Studio Mac".into(),
        platform: Platform::Mac,
        caps: vec![Capability::Screen, Capability::Input, Capability::Elements],
        allow_control: false,
        allow_agents: false,
        push: PushRegistration::Keep,
    };
    let closed_port = CLOSED_PORT.parse().map_err(|e| format!("{e}"))?;
    let client = Client::new(ClientConfig::new(closed_port, data_dir.to_path_buf(), device), |_| {}).map_err(|e| e.to_string())?;
    let overlay = cx.new(|_| OverlayState::default());
    let host = HostState::Ready(Arc::new(ExampleComputer));
    let settings = DeviceSettings { id: THIS_ID.into(), name: "Studio Mac".into(), allow_control: false, allow_agents: false };
    let state = cx.new(|cx| DevicesState::new(client, settings, Rc::new(|_, _| {}), host, overlay, cx));
    state.update(cx, |state, _| {
        state.connection = ConnectionState::Unavailable { reason: "This server has no device link (it answered 404)".into() };
        state.permissions = Some(Permissions { screen_capture: true, control: false });
    });
    Ok(state)
}

/// The Devices page and the assistant bar of a server without devices, in the light and the dark theme.
async fn take_no_device_link_pictures(state: &Entity<DevicesState>, pictures: &Pictures, cx: &mut AsyncApp) -> Result<(), String> {
    let assistant = cx.update(|cx| state.read(cx).assistant.clone());
    let page = {
        let state = state.clone();
        open_hidden(PAGE_SIZE, cx, move |window, cx| {
            let page = page::build(state, window, cx);
            cx.new(|cx| Root::new(page, window, cx)).into()
        })
        .await?
    };
    let bar = {
        let state = state.clone();
        open_hidden(BAR_SIZE, cx, move |window, cx| {
            let bar = cx.new(|cx| AssistantBar::new(state, assistant, window, cx));
            cx.new(|cx| Root::new(bar, window, cx)).into()
        })
        .await?
    };
    for (mode, name) in [(Mode::Light, "light"), (Mode::Dark, "dark")] {
        cx.update(|cx| crate::theme::set_mode(mode, cx));
        save_all(&[(page, &format!("devices-page-no-device-link-{name}")), (bar, &format!("assistant-bar-no-device-link-{name}"))], pictures, cx)?;
    }
    Ok(())
}

fn example_devices() -> Vec<Device> {
    let device = |id: &str, name: &str, platform, online, allow_control, minutes_ago: i64| Device {
        id: id.into(),
        name: name.into(),
        platform,
        caps: vec![Capability::Screen, Capability::Input, Capability::Elements],
        online,
        allow_control,
        allow_agents: online,
        last_seen: Some(now_ms() - minutes_ago * 60_000),
    };
    vec![
        device(THIS_ID, "Studio Mac", Platform::Mac, true, true, 0),
        device("pictures-office-pc", "Office PC", Platform::Windows, true, true, 0),
        device("pictures-pixel", "Pixel 9", Platform::Android, true, false, 0),
        device("pictures-old-laptop", "Old laptop", Platform::Windows, false, false, 60 * 26),
    ]
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

fn example_assistant(state: &Entity<DevicesState>, cx: &mut App) {
    let assistant = state.read(cx).assistant.clone();
    assistant.update(cx, |assistant, cx| {
        assistant.device = Some(THIS_ID.into());
        let session = &mut assistant.session;
        session.begin("Put this week's sales figures into a table in Notes").ok();
        session.started("example".into());
        let events = [
            AssistEvent::Started { account: "Claude".into(), model: "claude-sonnet".into() },
            AssistEvent::Delta { text: "Opening Notes and making the table.".into() },
            AssistEvent::Action { tool: "act".into(), input: r#"{"actions":[{"type":"open","target":"Notes"},{"type":"key","keys":"cmd+n"},{"type":"type","text":"Sales this week"}]}"#.into() },
            AssistEvent::Action { tool: "show".into(), input: r#"{"text":"The table goes here","marks":[{"element":14}]}"#.into() },
        ];
        for event in events {
            assistant.event("example", event, cx);
        }
        assistant.session.say("Use the figures from the spreadsheet, not the email").ok();
    });
}

async fn take_pictures(state: &Entity<DevicesState>, pictures: &Pictures, cx: &mut AsyncApp) -> Result<(), String> {
    let (overlay, assistant) = cx.update(|cx| (state.read(cx).overlay.clone(), state.read(cx).assistant.clone()));
    let page = {
        let state = state.clone();
        open_hidden(PAGE_SIZE, cx, move |window, cx| {
            let page = page::build(state, window, cx);
            cx.new(|cx| Root::new(page, window, cx)).into()
        })
        .await?
    };
    let source = example_screen()?;
    let screen = open_hidden(SCREEN_WINDOW_SIZE, cx, move |window, cx| {
        cx.new(|cx| {
            let mut view = RemoteScreenView::new("Office PC".into(), Platform::Windows, window, cx);
            view.opened(source, cx);
            view
        })
        .into()
    })
    .await?;
    let refused = open_hidden(SCREEN_WINDOW_SIZE, cx, |window, cx| {
        cx.new(|cx| {
            let mut view = RemoteScreenView::new("Pixel 9".into(), Platform::Android, window, cx);
            view.refused("Turn on \u{201c}Allow control\u{201d} on Pixel 9 first".into(), cx);
            view
        })
        .into()
    })
    .await?;
    let bar = {
        let state = state.clone();
        open_hidden(BAR_SIZE, cx, move |window, cx| {
            let bar = cx.new(|cx| AssistantBar::new(state, assistant, window, cx));
            cx.new(|cx| Root::new(bar, window, cx)).into()
        })
        .await?
    };
    let frames = open_overlay_view(FRAMES_SIZE, &overlay, cx, |state, cx| cx.new(|cx| MarksView::new(state, cx)).into()).await?;
    let indicator = open_overlay_view(INDICATOR_SIZE, &overlay, cx, |state, cx| cx.new(|cx| IndicatorView::new(state, Arc::new(|_: &mut App| {}), cx)).into()).await?;
    let question = open_overlay_view(QUESTION_SIZE, &overlay, cx, |state, cx| cx.new(|cx| QuestionView::new(state, cx)).into()).await?;
    // Long enough for the remote screen's tiles to be made on a background thread.
    cx.background_executor().timer(SETTLE).await;
    save_all(
        &[
            (page, "devices-page"),
            (screen, "remote-screen"),
            (refused, "remote-screen-refused"),
            (bar, "assistant-bar"),
            (frames, "overlay-frames"),
            (indicator, "overlay-indicator"),
            (question, "question-act"),
        ],
        pictures,
        cx,
    )?;
    overlay.update(cx, |overlay, cx| {
        let approve = Question::UseDevice {
            agent: "Claude (claude-sonnet) in \u{201c}Weekly report\u{201d}".into(),
            task: "Collect the sales figures and send the weekly report".into(),
        };
        overlay.ask(&approve, Box::new(Unanswered), cx);
    });
    save_all(&[(question, "question-approve")], pictures, cx)
}

/// Opens a window that is never shown: its pictures are rendered from what it would draw.
async fn open_hidden(
    (width, height): (f32, f32),
    cx: &mut AsyncApp,
    build: impl FnOnce(&mut Window, &mut App) -> AnyView + 'static,
) -> Result<AnyWindowHandle, String> {
    let opening = cx.update(|cx| {
        let bounds = Bounds::centered(None, size(px(width), px(height)), cx);
        let options = WindowOptions { window_bounds: Some(WindowBounds::Windowed(bounds)), focus: false, show: false, ..Default::default() };
        cx.open_window(options, move |window, cx| {
            let view = build(window, cx);
            cx.new(|_| HiddenRoot(view))
        })
    });
    opening.await.map(Into::into).map_err(|e| format!("{e:#}"))
}

async fn open_overlay_view(
    size: (f32, f32),
    overlay: &Entity<OverlayState>,
    cx: &mut AsyncApp,
    build: impl FnOnce(Entity<OverlayState>, &mut App) -> AnyView + 'static,
) -> Result<AnyWindowHandle, String> {
    let overlay = overlay.clone();
    open_hidden(size, cx, move |_, cx| build(overlay, cx)).await
}

/// The root of a hidden picture window.
struct HiddenRoot(AnyView);

impl Render for HiddenRoot {
    fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
        div().size_full().child(self.0.clone())
    }
}

fn example_screen() -> Result<Arc<SyntheticScreen>, String> {
    let size = ScreenSize { width: 1920, height: 1080 };
    let source = Arc::new(SyntheticScreen::new(size, true).map_err(|e| e.to_string())?);
    let mut painter = DesktopPainter::new(size);
    let first = painter.frame(0).map_err(|e| e.to_string())?.ok_or("the made-up screen is empty")?;
    source.receive(&first).map_err(|e| e.to_string())?;
    Ok(source)
}

fn save_all(shots: &[(AnyWindowHandle, &str)], pictures: &Pictures, cx: &mut AsyncApp) -> Result<(), String> {
    for (window, name) in shots {
        window
            .update(cx, |_, window, cx| {
                // The windows are never shown, so nothing draws them by itself: draw the newest state now.
                window.draw(cx).clear(cx);
                pictures.save(window, name)
            })
            .map_err(|e| format!("{name}: {e:#}"))?
            .map_err(|e| format!("{name}: {e}"))?;
    }
    Ok(())
}
