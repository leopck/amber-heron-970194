//! `--device-pictures <dir>`: opens every devices window with made-up content (no server: the client points at a
//! closed port) and saves a picture of each, rendered by gpui from the window itself. Exits when done.
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use agenthub_core::api::Device;
use agenthub_core::{AssistEvent, Capability, Client, ClientConfig, ConnectionState, DeviceInfo, Platform, PushRegistration, ScreenSize};
use agenthub_core::{SessionInfo, SessionKind};
use agenthub_device::{DesktopHost, OsRect, Permissions, Question};
use gpui::{AnyWindowHandle, App, AppContext, AsyncApp, Bounds, Entity, WindowBounds, WindowOptions, px, size};

use super::hosting::question::Answer;
use super::hosting::windows::{IndicatorView, MarksView, QuestionView};
use super::hosting::{DesktopOverlay, OverlayState};
use super::screen::synthetic::{DesktopPainter, SyntheticScreen};
use super::state::{DevicesState, HostState};
use super::assistant::bar::{self, BarKeyboard};
use super::{DeviceSettings, page, screen};
use crate::pictures::Pictures;
use crate::theme::{Mode, Theme};

/// Long enough for the windows to open and draw their first frames.
const SETTLE: Duration = Duration::from_millis(1500);
const THIS_ID: &str = "pictures-this-computer";
/// Nothing listens there, so the made-up client stays offline.
const CLOSED_PORT: &str = "http://127.0.0.1:9/";

/// A question nobody answers: the pictures only show it.
struct Unanswered;

impl Answer for Unanswered {
    fn give(self: Box<Self>, _: bool) {}
}

pub fn run(dir: PathBuf, cx: &mut App) {
    cx.set_global(Theme::new(Mode::from_appearance(cx.window_appearance())));
    gpui_component::init(cx);
    let data_dir = std::env::temp_dir().join(format!("agenthub-device-pictures-{}", std::process::id()));
    let state = match example_state(&data_dir, cx) {
        Ok(state) => state,
        Err(e) => {
            eprintln!("agenthub --device-pictures: {e}");
            std::process::exit(2);
        }
    };
    let pictures = Pictures::into_dir(dir);
    cx.spawn(async move |cx| {
        let saved = take_pictures(&state, &pictures, cx).await;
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
    let numbers = Arc::new(Mutex::new(Vec::new()));
    super::hosting::windows::open(&overlay, &numbers, Arc::new(|_: &mut App| {}), cx);
    let (desktop_overlay, _requests) = DesktopOverlay::new(client.agent_stopper(), numbers);
    let host = match DesktopHost::new(Arc::new(desktop_overlay)) {
        Ok(host) => HostState::Ready(Arc::new(host)),
        Err(e) => HostState::Failed(e.to_string().into()),
    };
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
        };
        overlay.ask(&act, Box::new(Unanswered), cx);
    });
    example_assistant(&state, cx);
    Ok(state)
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
    let page_window = open_page(state, cx).await?;
    let screen_window = open_example_screen(cx).await?;
    let refused_window = cx.update(|cx| screen::open_window("Pixel 9".into(), Platform::Android, cx)).await.map_err(|e| format!("{e:#}"))?;
    refused_window
        .update(cx, |view, _, cx| view.refused("Turn on \u{201c}Allow control\u{201d} on Pixel 9 first".into(), cx))
        .map_err(|e| format!("{e:#}"))?;
    cx.update(|cx| bar::show(state, BarKeyboard::Leave, cx));
    cx.background_executor().timer(SETTLE).await;
    let bar = cx.update(|cx| state.read(cx).assistant.read(cx).bar()).ok_or("the assistant bar did not open")?;
    let mut shots: Vec<(AnyWindowHandle, &str)> =
        vec![(page_window, "devices-page"), (screen_window, "remote-screen"), (refused_window.into(), "remote-screen-refused"), (bar, "assistant-bar")];
    shots.extend(cx.update(overlay_windows));
    save_all(&shots, pictures, cx)?;
    let overlay = cx.update(|cx| state.read(cx).overlay.clone());
    overlay.update(cx, |overlay, cx| {
        let approve = Question::UseDevice { agent: "Claude (claude-sonnet) in \u{201c}Weekly report\u{201d}".into(), task: "Collect the sales figures and send the weekly report".into() };
        overlay.ask(&approve, Box::new(Unanswered), cx);
    });
    cx.background_executor().timer(SETTLE).await;
    let question = cx.update(overlay_windows).into_iter().filter(|(_, name)| *name == "question-act").map(|(w, _)| (w, "question-approve")).collect::<Vec<_>>();
    save_all(&question, pictures, cx)
}

async fn open_page(state: &Entity<DevicesState>, cx: &mut AsyncApp) -> Result<AnyWindowHandle, String> {
    let state = state.clone();
    let opening = cx.update(|cx| {
        let bounds = Bounds::centered(None, size(px(900.), px(980.)), cx);
        let options = WindowOptions { window_bounds: Some(WindowBounds::Windowed(bounds)), focus: false, ..Default::default() };
        cx.open_window(options, move |window, cx| {
            let page = page::build(state, window, cx);
            cx.new(|cx| gpui_component::Root::new(page, window, cx))
        })
    });
    opening.await.map(Into::into).map_err(|e| format!("{e:#}"))
}

async fn open_example_screen(cx: &mut AsyncApp) -> Result<AnyWindowHandle, String> {
    let size = ScreenSize { width: 1920, height: 1080 };
    let source = Arc::new(SyntheticScreen::new(size, true).map_err(|e| e.to_string())?);
    let mut painter = DesktopPainter::new(size);
    let first = painter.frame(0).map_err(|e| e.to_string())?.ok_or("the made-up screen is empty")?;
    source.receive(&first).map_err(|e| e.to_string())?;
    let window = cx.update(|cx| screen::open_window("Office PC".into(), Platform::Windows, cx)).await.map_err(|e| format!("{e:#}"))?;
    window.update(cx, |view, _, cx| view.opened(source, cx)).map_err(|e| format!("{e:#}"))?;
    cx.update(|cx| screen::fit_window(window, size, cx));
    Ok(window.into())
}

fn overlay_windows(cx: &mut App) -> Vec<(AnyWindowHandle, &'static str)> {
    cx.windows()
        .into_iter()
        .filter_map(|window| {
            let name = if window.downcast::<MarksView>().is_some() {
                "overlay-frames"
            } else if window.downcast::<IndicatorView>().is_some() {
                "overlay-indicator"
            } else if window.downcast::<QuestionView>().is_some() {
                "question-act"
            } else {
                return None;
            };
            Some((window, name))
        })
        .collect()
}

fn save_all(shots: &[(AnyWindowHandle, &str)], pictures: &Pictures, cx: &mut AsyncApp) -> Result<(), String> {
    for (window, name) in shots {
        window
            .update(cx, |_, window, cx| {
                // Windows behind other apps' windows are not redrawn by themselves; draw the newest state now.
                window.draw(cx).clear(cx);
                pictures.save(window, name)
            })
            .map_err(|e| format!("{name}: {e:#}"))?
            .map_err(|e| format!("{name}: {e}"))?;
    }
    Ok(())
}
