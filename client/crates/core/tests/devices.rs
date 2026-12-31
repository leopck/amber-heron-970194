#![cfg(unix)]
//! The device socket against a real local AgentHub: one client shows its (synthetic) screen, another views and
//! controls it, an agent looks at it, and the close codes of docs/DEVICES.md. No real screen or input is touched.
use agenthub_testkit as common;

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use agenthub_core::screen::{Frame, Rect};
use agenthub_core::{
    Call, CallAnswer, CancelToken, ConnectionState, DeviceHost, Element, Error, Event, FrameSink, InputEvent, MouseButton,
    ScreenAnswer, ScreenSize, SessionEvent, SessionInfo, SessionKind,
};
use common::{Server, client, client_in, device, sign_in};

const WAIT: Duration = Duration::from_secs(15);
const SIZE: ScreenSize = ScreenSize { width: 320, height: 200 };

/// A screen in memory: a grey picture with a white bar that moves on every frame.
#[derive(Default)]
struct FakeHost {
    capturing: Arc<AtomicBool>,
    frames: Arc<AtomicU32>,
    inputs: Mutex<Vec<InputEvent>>,
    sessions: Mutex<Vec<SessionInfo>>,
    calls: Mutex<Vec<Call>>,
}

fn picture(frame: u32) -> Vec<u8> {
    let mut pixels = vec![90u8; (SIZE.width * SIZE.height * 4) as usize];
    let bar = (frame * 8) % SIZE.height;
    for y in bar..(bar + 8).min(SIZE.height) {
        let row = (y * SIZE.width * 4) as usize;
        pixels[row..row + (SIZE.width * 4) as usize].fill(255);
    }
    pixels
}

impl DeviceHost for FakeHost {
    fn screen(&self) -> agenthub_core::Result<ScreenSize> {
        Ok(SIZE)
    }

    fn start_capture(&self, sink: FrameSink) -> agenthub_core::Result<()> {
        self.capturing.store(true, Ordering::SeqCst);
        let (capturing, frames) = (self.capturing.clone(), self.frames.clone());
        std::thread::spawn(move || {
            while capturing.load(Ordering::SeqCst) {
                let n = frames.fetch_add(1, Ordering::SeqCst);
                let pixels = picture(n);
                let dirty = [Rect::new(0, 0, SIZE.width, SIZE.height)];
                sink.push(&Frame { width: SIZE.width, height: SIZE.height, stride: SIZE.width as usize * 4, bgra: &pixels, dirty: Some(&dirty) });
                std::thread::sleep(Duration::from_millis(20));
            }
        });
        Ok(())
    }

    fn stop_capture(&self) {
        self.capturing.store(false, Ordering::SeqCst);
    }

    fn input(&self, events: &[InputEvent]) -> agenthub_core::Result<()> {
        self.inputs.lock().unwrap().extend_from_slice(events);
        Ok(())
    }

    fn call(&self, call: Call, cancel: CancelToken) -> agenthub_core::Result<CallAnswer> {
        self.calls.lock().unwrap().push(call.clone());
        match call {
            // Runs until the person stops it.
            Call::Act { .. } => {
                cancel.wait_timeout(WAIT);
                Err(Error::Cancelled)
            }
            Call::Look { edge } => {
                let pixels = picture(0);
                let frame = Frame { width: SIZE.width, height: SIZE.height, stride: SIZE.width as usize * 4, bgra: &pixels, dirty: None };
                let picture = agenthub_core::screen::encode_picture(&frame, edge.min(160), 80)?;
                let button = Element { id: 1, role: "button".into(), label: Some("OK".into()), value: None, focused: false, x: 10, y: 20, w: 40, h: 20 };
                Ok(CallAnswer::Screen(ScreenAnswer { app: Some("Fake".into()), title: None, screen: SIZE, elements: vec![button], note: None, picture }))
            }
            Call::Show { .. } => Ok(CallAnswer::Shown),
            Call::Approve { .. } => Ok(CallAnswer::Approval(true)),
        }
    }

    fn session_changed(&self, sessions: &[SessionInfo]) {
        *self.sessions.lock().unwrap() = sessions.to_vec();
    }
}

fn wait_online(events: &common::Events) {
    events.wait_for("the device socket to be online", WAIT, |e| matches!(e, Event::Connection(ConnectionState::Online)).then_some(()));
}

fn wait_online_with_device_control(client: &agenthub_core::Client, events: &common::Events) {
    wait_online(events);
    assert!(client.server_allows_device_control(), "the test server runs with DEVICE_CONTROL=on");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_viewer_sees_and_controls_another_device() {
    let server = Server::start();
    let (shown, shown_events, _) = client(&server, "shown", device("core-test-shown", "Shown"));
    sign_in(&shown).await;
    let host = Arc::new(FakeHost::default());
    shown.set_host(Some(host.clone()));
    wait_online_with_device_control(&shown, &shown_events);
    let (viewer, viewer_events, _) = client(&server, "viewer", device("core-test-viewer", "Viewer"));
    sign_in(&viewer).await;
    wait_online(&viewer_events);
    let devices = viewer.devices().await.unwrap();
    let target = devices.iter().find(|d| d.id == "core-test-shown").expect("the shown device is listed");
    assert!(target.online && target.allow_control && target.allow_agents);

    let screen = viewer.open_device("core-test-shown", true).await.unwrap();
    assert_eq!(screen.size(), SIZE);
    assert!(screen.control());
    for _ in 0..3 {
        viewer_events.wait_for("a picture", WAIT, |e| matches!(e, Event::Session(SessionEvent::Picture { .. })).then_some(()));
        let patches = screen.take_changes();
        assert!(!patches.is_empty());
        screen.presented();
    }
    let whole = screen.snapshot();
    assert_eq!((whole.rect.w, whole.rect.h), (SIZE.width, SIZE.height));
    assert!(whole.bgra.as_chunks::<4>().0.iter().any(|p| p[0] > 200), "the white bar arrived");
    assert!(host.frames.load(Ordering::SeqCst) >= 3);
    let indicator = host.sessions.lock().unwrap().clone();
    assert_eq!(indicator.iter().map(|s| (s.from.as_str(), s.kind)).collect::<Vec<_>>(), [("Viewer", SessionKind::Control)]);

    let input = [InputEvent::Down { x: 5, y: 6, button: MouseButton::Left }, InputEvent::Key { code: "KeyA".into(), down: true }];
    screen.input(&input).unwrap();
    for _ in 0..100 {
        if host.inputs.lock().unwrap().len() == 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(*host.inputs.lock().unwrap(), input);

    screen.close();
    shown_events.wait_for("the session to end on the shown device", WAIT, |e| match e {
        Event::Session(SessionEvent::Hosting(sessions)) if sessions.is_empty() => Some(()),
        _ => None,
    });
    assert!(!host.capturing.load(Ordering::SeqCst), "capture stops with the last session");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_with_control_off_refuses_viewers() {
    let server = Server::start();
    let (shown, shown_events, _) = client(&server, "shown", device("core-test-shown", "Shown"));
    sign_in(&shown).await;
    shown.set_host(Some(Arc::new(FakeHost::default())));
    wait_online(&shown_events);
    shown.set_device(false, false);
    let (viewer, viewer_events, _) = client(&server, "viewer", device("core-test-viewer", "Viewer"));
    sign_in(&viewer).await;
    wait_online(&viewer_events);
    let refused = viewer.open_device("core-test-shown", false).await;
    assert!(matches!(refused, Err(Error::Refused(_))), "{refused:?}");
}

/// HMAC-SHA256, as server/src/tokens.js signs run tokens.
fn hmac_sha256(key: &[u8], message: &[u8]) -> Vec<u8> {
    use sha2::{Digest, Sha256};
    let mut block = [0u8; 64];
    block[..key.len()].copy_from_slice(key);
    let pad = |byte: u8| block.iter().map(|b| b ^ byte).collect::<Vec<u8>>();
    let inner = Sha256::new().chain_update(pad(0x36)).chain_update(message).finalize();
    Sha256::new().chain_update(pad(0x5c)).chain_update(inner).finalize().to_vec()
}

/// The token an agent run gets in its environment (`runToken` of server/src/tokens.js).
fn run_token(project: &str, response: &str) -> String {
    let signature = hmac_sha256(common::SESSION_SECRET.as_bytes(), format!("project-run:{project}:{response}").as_bytes());
    let hex: String = signature.iter().map(|b| format!("{b:02x}")).collect();
    format!("pt_{project}.{response}.{}", &hex[..40])
}

#[tokio::test(flavor = "multi_thread")]
async fn an_agent_run_asks_once_then_looks_at_the_screen() {
    let server = Server::start();
    let (shown, shown_events, _) = client(&server, "shown", device("core-test-shown", "Shown"));
    sign_in(&shown).await;
    let host = Arc::new(FakeHost::default());
    shown.set_host(Some(host.clone()));
    wait_online(&shown_events);
    let project = shown.create_project("Agents").await.unwrap();
    let conversation = shown.create_conversation(&project.id, None).await.unwrap();
    // A turn that runs long enough for the agent's calls.
    let turn = shown.send(&conversation.id, "chunks=400 delay=50", &[], &[]).await.unwrap();
    let response = turn.responses[0].id.clone();
    shown_events.wait_for("the run to start", WAIT, |e| match e {
        Event::Turn { turn: t, .. } if t.id == turn.id && t.responses[0].status == agenthub_core::api::Status::Running => Some(()),
        _ => None,
    });

    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let look = |token: String| {
        let url = server.url().join("/api/automation/devices/core-test-shown/look").unwrap();
        async move {
            let response = reqwest::Client::new().post(url).header("x-agenthub-project-token", token).json(&serde_json::json!({})).send().await.unwrap();
            (response.status().as_u16(), response.json::<serde_json::Value>().await.unwrap())
        }
    };
    let (status, answer) = look(run_token(&project.id, &response)).await;
    assert_eq!(status, 200, "{answer}");
    let text = answer["text"].as_str().unwrap_or_default();
    assert!(text.contains("Fake") && text.contains("button \"OK\""), "{answer}");
    assert!(answer["picture"].as_str().is_some_and(|p| !p.is_empty()), "the picture came with the answer");
    let (status, _) = look(run_token(&project.id, &response)).await;
    assert_eq!(status, 200);
    let calls = host.calls.lock().unwrap().clone();
    assert!(matches!(&calls[..], [Call::Approve { .. }, Call::Look { edge: 1280 }, Call::Look { .. }]), "{calls:?}");

    // "Esc twice": the act under way ends at once, and Allow agents stays on.
    let act_url = server.url().join("/api/automation/devices/core-test-shown/act").unwrap();
    let token = run_token(&project.id, &response);
    let act = tokio::spawn(async move {
        let body = serde_json::json!({"actions": [{"type": "wait", "ms": 10}]});
        let response = reqwest::Client::new().post(act_url).header("x-agenthub-project-token", token).json(&body).send().await.unwrap();
        (response.status().as_u16(), response.text().await.unwrap())
    });
    for _ in 0..200 {
        if host.calls.lock().unwrap().iter().any(|c| matches!(c, Call::Act { .. })) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let started = std::time::Instant::now();
    shown.stop_agents();
    let (status, body) = act.await.unwrap();
    assert!(started.elapsed() < Duration::from_secs(3), "the act ended at once");
    assert_ne!(status, 200);
    assert!(body.contains("stopped the agent"), "{body}");
    assert!(shown.devices().await.unwrap().iter().any(|d| d.id == "core-test-shown" && d.allow_agents));
    // The stop lasts: the run's approval is withdrawn, so it is refused without asking again.
    let asked_before = host.calls.lock().unwrap().iter().filter(|c| matches!(c, Call::Approve { .. })).count();
    let (status, answer) = look(run_token(&project.id, &response)).await;
    assert_eq!(status, 403, "{answer}");
    let asked_after = host.calls.lock().unwrap().iter().filter(|c| matches!(c, Call::Approve { .. })).count();
    assert_eq!(asked_after, asked_before, "a stopped run is not asked about again");
    shown.cancel(&turn.id).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_connection_with_the_same_device_id_replaces_the_first() {
    let server = Server::start();
    let (first, first_events, data_dir) = client(&server, "first", device("core-test-shared", "Phone"));
    sign_in(&first).await;
    wait_online(&first_events);
    // The broadcast extension: same login, same device id.
    let (second, second_events) = client_in(&server, &data_dir, device("core-test-shared", "Phone"));
    wait_online(&second_events);
    first_events.wait_for("the first to be replaced", WAIT, |e| matches!(e, Event::Connection(ConnectionState::Replaced)).then_some(()));
    // It stays away by itself: no new hello takes the device back from the second.
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(second.known_devices().iter().any(|d| d.id == "core-test-shared" && d.online));
    drop(second);
    first.set_device_connection(true);
    wait_online(&first_events);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_live_assistant_refuses_an_empty_instruction() {
    let server = Server::start();
    let (shown, events, _) = client(&server, "shown", device("core-test-shown", "Shown"));
    sign_in(&shown).await;
    shown.set_host(Some(Arc::new(FakeHost::default())));
    wait_online(&events);
    let started = shown.assist_start("core-test-shown", None, None, "  ").await;
    assert!(matches!(started, Err(Error::Refused(_))), "{started:?}");
}
