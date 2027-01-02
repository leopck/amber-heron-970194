#![cfg(unix)]
//! The device socket against a real local AgentHub: one client shows its (synthetic) screen, another views and
//! controls it, an agent looks at it, and the close codes of docs/DEVICES.md. No real screen or input is touched.
use agenthub_testkit as common;

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use agenthub_core::screen::{Frame, Rect};
use agenthub_core::{
    AssistEvent, Call, CallAnswer, CancelToken, ConnectionState, DeviceHost, Element, Error, Event,
    FrameSink, InputEvent, MouseButton, ScreenAnswer, ScreenSize, SessionEvent, SessionInfo,
    SessionKind,
};
use common::{Server, client, client_in, device, run_token, sign_in};

const WAIT: Duration = Duration::from_secs(15);
const SIZE: ScreenSize = ScreenSize {
    width: 320,
    height: 200,
};

/// A screen in memory: a grey picture with a white bar that moves on every frame.
#[derive(Default)]
struct FakeHost {
    capturing: Arc<AtomicBool>,
    frames: Arc<AtomicU32>,
    inputs: Mutex<Vec<InputEvent>>,
    sessions: Mutex<Vec<SessionInfo>>,
    calls: Mutex<Vec<Call>>,
    /// `act` answers at once instead of running until stopped.
    quick_act: AtomicBool,
    /// When each call arrived and was answered.
    call_times: Mutex<Vec<(Instant, Instant)>>,
    look: Mutex<LookBehaviour>,
}

#[derive(Default, Clone, Copy)]
enum LookBehaviour {
    #[default]
    Answers,
    Panics,
    /// Returns only when cancelled (or after `WAIT`).
    Hangs,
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
                sink.push(&Frame {
                    width: SIZE.width,
                    height: SIZE.height,
                    stride: SIZE.width as usize * 4,
                    bgra: &pixels,
                    dirty: Some(&dirty),
                });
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
        let arrived = Instant::now();
        self.calls.lock().unwrap().push(call.clone());
        let answer = self.answer(call, cancel);
        self.call_times
            .lock()
            .unwrap()
            .push((arrived, Instant::now()));
        answer
    }

    fn session_changed(&self, sessions: &[SessionInfo]) {
        *self.sessions.lock().unwrap() = sessions.to_vec();
    }
}

impl FakeHost {
    fn answer(&self, call: Call, cancel: CancelToken) -> agenthub_core::Result<CallAnswer> {
        match call {
            Call::Act { edge, .. } if self.quick_act.load(Ordering::SeqCst) => {
                self.answer(Call::Look { edge }, cancel)
            }
            // Runs until the person stops it.
            Call::Act { .. } => {
                cancel.wait_timeout(WAIT);
                Err(Error::Cancelled)
            }
            Call::Look { .. } if matches!(*self.look.lock().unwrap(), LookBehaviour::Panics) => {
                panic!("the fake screen reader broke")
            }
            Call::Look { .. } if matches!(*self.look.lock().unwrap(), LookBehaviour::Hangs) => {
                cancel.wait_timeout(WAIT);
                Err(Error::Cancelled)
            }
            Call::Look { edge } => {
                let pixels = picture(0);
                let frame = Frame {
                    width: SIZE.width,
                    height: SIZE.height,
                    stride: SIZE.width as usize * 4,
                    bgra: &pixels,
                    dirty: None,
                };
                let picture = agenthub_core::screen::encode_picture(&frame, edge.min(160), 80)?;
                let button = Element {
                    id: 1,
                    role: "button".into(),
                    label: Some("OK".into()),
                    value: None,
                    focused: false,
                    x: 10,
                    y: 20,
                    w: 40,
                    h: 20,
                };
                Ok(CallAnswer::Screen(ScreenAnswer {
                    app: Some("Fake".into()),
                    title: None,
                    screen: SIZE,
                    elements: vec![button],
                    note: None,
                    picture,
                }))
            }
            Call::Show { .. } => Ok(CallAnswer::Shown),
            Call::Approve { .. } => Ok(CallAnswer::Approval(true)),
        }
    }
}

fn wait_online(events: &common::Events) {
    events.wait_for("the device socket to be online", WAIT, |e| {
        matches!(e, Event::Connection(ConnectionState::Online)).then_some(())
    });
}

fn wait_online_with_device_control(client: &agenthub_core::Client, events: &common::Events) {
    wait_online(events);
    assert!(
        client.server_allows_device_control(),
        "the test server runs with DEVICE_CONTROL=on"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_viewer_sees_and_controls_another_device() {
    let server = Server::start();
    let (shown, shown_events, _) = client(&server, "shown", device("core-test-shown", "Shown"));
    sign_in(&shown).await;
    let host = Arc::new(FakeHost::default());
    shown.set_host(Some(host.clone()));
    wait_online_with_device_control(&shown, &shown_events);
    let (viewer, viewer_events, _) =
        client(&server, "viewer", device("core-test-viewer", "Viewer"));
    sign_in(&viewer).await;
    wait_online(&viewer_events);
    let devices = viewer.devices().await.unwrap();
    let target = devices
        .iter()
        .find(|d| d.id == "core-test-shown")
        .expect("the shown device is listed");
    assert!(target.online && target.allow_control && target.allow_agents);

    let screen = viewer.open_device("core-test-shown", true).await.unwrap();
    assert_eq!(screen.size(), SIZE);
    assert!(screen.control());
    for _ in 0..3 {
        viewer_events.wait_for("a picture", WAIT, |e| {
            matches!(e, Event::Session(SessionEvent::Picture { .. })).then_some(())
        });
        let patches = screen.take_changes();
        assert!(!patches.is_empty());
        screen.presented();
    }
    let whole = screen.snapshot();
    assert_eq!((whole.rect.w, whole.rect.h), (SIZE.width, SIZE.height));
    assert!(
        whole.bgra.as_chunks::<4>().0.iter().any(|p| p[0] > 200),
        "the white bar arrived"
    );
    assert!(host.frames.load(Ordering::SeqCst) >= 3);
    let indicator = host.sessions.lock().unwrap().clone();
    assert_eq!(
        indicator
            .iter()
            .map(|s| (s.from.as_str(), s.kind))
            .collect::<Vec<_>>(),
        [("Viewer", SessionKind::Control)]
    );

    let input = [
        InputEvent::Down {
            x: 5,
            y: 6,
            button: MouseButton::Left,
        },
        InputEvent::Key {
            code: "KeyA".into(),
            down: true,
        },
    ];
    screen.input(&input).unwrap();
    for _ in 0..100 {
        if host.inputs.lock().unwrap().len() == 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(*host.inputs.lock().unwrap(), input);

    screen.close();
    shown_events.wait_for(
        "the session to end on the shown device",
        WAIT,
        |e| match e {
            Event::Session(SessionEvent::Hosting(sessions)) if sessions.is_empty() => Some(()),
            _ => None,
        },
    );
    assert!(
        !host.capturing.load(Ordering::SeqCst),
        "capture stops with the last session"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_with_control_off_refuses_viewers() {
    let server = Server::start();
    let (shown, shown_events, _) = client(&server, "shown", device("core-test-shown", "Shown"));
    sign_in(&shown).await;
    shown.set_host(Some(Arc::new(FakeHost::default())));
    wait_online(&shown_events);
    shown.set_device(false, false);
    let (viewer, viewer_events, _) =
        client(&server, "viewer", device("core-test-viewer", "Viewer"));
    sign_in(&viewer).await;
    wait_online(&viewer_events);
    let refused = viewer.open_device("core-test-shown", false).await;
    assert!(matches!(refused, Err(Error::Refused(_))), "{refused:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_agent_run_asks_once_then_looks_at_the_screen() {
    let server = Server::start();
    let (shown, shown_events, _) = client(&server, "shown", device("core-test-shown", "Shown"));
    sign_in(&shown).await;
    let host = Arc::new(FakeHost::default());
    shown.set_host(Some(host.clone()));
    wait_online(&shown_events);
    let run = start_long_run(&shown, &shown_events).await;
    let (project, response, turn) = (run.project.clone(), run.response.clone(), run.turn.clone());
    let look = |token: String| agent_look(&server, token);
    let (status, answer) = look(run_token(&project, &response)).await;
    assert_eq!(status, 200, "{answer}");
    let text = answer["text"].as_str().unwrap_or_default();
    assert!(
        text.contains("Fake") && text.contains("button \"OK\""),
        "{answer}"
    );
    assert!(
        answer["picture"].as_str().is_some_and(|p| !p.is_empty()),
        "the picture came with the answer"
    );
    let (status, _) = look(run_token(&project, &response)).await;
    assert_eq!(status, 200);
    let calls = host.calls.lock().unwrap().clone();
    assert!(
        matches!(
            &calls[..],
            [
                Call::Approve { .. },
                Call::Look { edge: 1280 },
                Call::Look { .. }
            ]
        ),
        "{calls:?}"
    );

    // "Esc twice": the act under way ends at once, and Allow agents stays on.
    let act_url = server
        .url()
        .join("/api/automation/devices/core-test-shown/act")
        .unwrap();
    let token = run_token(&project, &response);
    let act = tokio::spawn(async move {
        let body = serde_json::json!({"actions": [{"type": "wait", "ms": 10}]});
        let response = reqwest::Client::new()
            .post(act_url)
            .header("x-agenthub-project-token", token)
            .json(&body)
            .send()
            .await
            .unwrap();
        (response.status().as_u16(), response.text().await.unwrap())
    });
    for _ in 0..200 {
        if host
            .calls
            .lock()
            .unwrap()
            .iter()
            .any(|c| matches!(c, Call::Act { .. }))
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let started = std::time::Instant::now();
    shown.stop_agents();
    let (status, body) = act.await.unwrap();
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "the act ended at once"
    );
    assert_ne!(status, 200);
    assert!(body.contains("stopped the agent"), "{body}");
    assert!(
        shown
            .devices()
            .await
            .unwrap()
            .iter()
            .any(|d| d.id == "core-test-shown" && d.allow_agents)
    );
    // The stop lasts: the run's approval is withdrawn, so it is refused without asking again.
    let asked_before = host
        .calls
        .lock()
        .unwrap()
        .iter()
        .filter(|c| matches!(c, Call::Approve { .. }))
        .count();
    let (status, answer) = look(run_token(&project, &response)).await;
    assert_eq!(status, 403, "{answer}");
    let asked_after = host
        .calls
        .lock()
        .unwrap()
        .iter()
        .filter(|c| matches!(c, Call::Approve { .. }))
        .count();
    assert_eq!(
        asked_after, asked_before,
        "a stopped run is not asked about again"
    );
    shown.cancel(&turn).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_look_that_panics_or_hangs_on_the_device_is_still_answered_in_time() {
    let server = Server::start();
    let (shown, shown_events, _) = client(&server, "shown", device("core-test-shown", "Shown"));
    sign_in(&shown).await;
    let host = Arc::new(FakeHost::default());
    shown.set_host(Some(host.clone()));
    wait_online(&shown_events);
    let run = start_long_run(&shown, &shown_events).await;
    let token = || run_token(&run.project, &run.response);
    assert_eq!(
        agent_look(&server, token()).await.0,
        200,
        "the run is approved and looks once"
    );

    *host.look.lock().unwrap() = LookBehaviour::Panics;
    let started = Instant::now();
    let (status, answer) = agent_look(&server, token()).await;
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "a panic is answered at once, not when the server gives up"
    );
    assert_ne!(status, 200);
    assert!(
        answer.to_string().contains("failed while answering"),
        "{answer}"
    );

    *host.look.lock().unwrap() = LookBehaviour::Hangs;
    let started = Instant::now();
    let (status, answer) = agent_look(&server, token()).await;
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "answered before the server's 10 s: {:?}",
        started.elapsed()
    );
    assert_ne!(status, 200);
    assert!(
        answer.to_string().contains("did not answer in time"),
        "{answer}"
    );

    *host.look.lock().unwrap() = LookBehaviour::Answers;
    assert_eq!(
        agent_look(&server, token()).await.0,
        200,
        "the device link still works afterwards"
    );
    shown.cancel(&run.turn).await.unwrap();
}

/// A chat turn of the person that runs long enough for an agent's calls, and its run token's parts.
struct LongRun {
    project: String,
    response: String,
    turn: String,
}

async fn start_long_run(client: &agenthub_core::Client, events: &common::Events) -> LongRun {
    let project = client.create_project("Agents").await.unwrap();
    let conversation = client.create_conversation(&project.id, None).await.unwrap();
    let turn = client
        .send(&conversation.id, "chunks=400 delay=50", &[], &[])
        .await
        .unwrap();
    events.wait_for("the run to start", WAIT, |e| match e {
        Event::Turn { turn: t, .. }
            if t.id == turn.id && t.responses[0].status == agenthub_core::api::Status::Running =>
        {
            Some(())
        }
        _ => None,
    });
    LongRun {
        project: project.id,
        response: turn.responses[0].id.clone(),
        turn: turn.id.clone(),
    }
}

/// `agenthub device look` of an agent run, as the server's automation route answers it.
async fn agent_look(server: &Server, token: String) -> (u16, serde_json::Value) {
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let url = server
        .url()
        .join("/api/automation/devices/core-test-shown/look")
        .unwrap();
    let response = reqwest::Client::new()
        .post(url)
        .header("x-agenthub-project-token", token)
        .json(&serde_json::json!({}))
        .send()
        .await
        .unwrap();
    (response.status().as_u16(), response.json().await.unwrap())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stop_pressed_offline_reaches_the_server_after_a_restart() {
    let server = Server::start();
    let (shown, events, data_dir) = client(&server, "shown", device("core-test-shown", "Shown"));
    sign_in(&shown).await;
    shown.set_host(Some(Arc::new(FakeHost::default())));
    wait_online_with_device_control(&shown, &events);
    let run = start_long_run(&shown, &events).await;
    assert_eq!(
        agent_look(&server, run_token(&run.project, &run.response))
            .await
            .0,
        200,
        "the run is approved"
    );

    shown.set_device_connection(false);
    events.wait_for("the socket to close", WAIT, |e| {
        matches!(e, Event::Connection(ConnectionState::Disabled)).then_some(())
    });
    shown.stop_agents();
    drop(shown);

    // The app starts again: the stop it could not send goes out right after hello.
    let (again, events) = client_in(&server, &data_dir, device("core-test-shown", "Shown"));
    let host = Arc::new(FakeHost::default());
    again.set_host(Some(host.clone()));
    wait_online(&events);
    let (status, answer) = agent_look(&server, run_token(&run.project, &run.response)).await;
    assert_eq!(status, 403, "{answer}");
    assert!(
        host.calls.lock().unwrap().is_empty(),
        "the stopped run never reached the device again"
    );
    assert!(
        !data_dir.join("secrets/agents-stop").exists(),
        "the stop is no longer pending once sent"
    );
    again.cancel(&run.turn).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_connection_with_the_same_device_id_replaces_the_first() {
    let server = Server::start();
    let (first, first_events, data_dir) =
        client(&server, "first", device("core-test-shared", "Phone"));
    sign_in(&first).await;
    wait_online(&first_events);
    // The broadcast extension: same login, same device id.
    let (second, second_events) =
        client_in(&server, &data_dir, device("core-test-shared", "Phone"));
    wait_online(&second_events);
    first_events.wait_for("the first to be replaced", WAIT, |e| {
        matches!(e, Event::Connection(ConnectionState::Replaced)).then_some(())
    });
    // It stays away by itself: no new hello takes the device back from the second.
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(
        second
            .known_devices()
            .iter()
            .any(|d| d.id == "core-test-shared" && d.online)
    );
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
    let started = shown
        .assist_start("core-test-shown", None, None, "  ")
        .await;
    assert!(matches!(started, Err(Error::Refused(_))), "{started:?}");
}

// ------------------------------------------------------------------------------------------------ live assistant

/// A scripted OpenAI-compatible endpoint (`/v1/chat/completions`, streamed). For the newest instruction it asks for
/// one `act` (on the element named by the instruction: "Cancel" → 2, else 1), then says "Done."; an instruction with
/// "slowly" is answered with slow text instead, so it can be corrected while the answer is being written.
struct FakeModel {
    port: u16,
    requests: Arc<Mutex<Vec<ModelRequest>>>,
}

#[derive(Clone)]
struct ModelRequest {
    arrived: Instant,
    answered: Option<Instant>,
    messages: serde_json::Value,
}

/// A message's text, whether it carries a picture (a list of parts) or not.
fn message_text(message: &serde_json::Value) -> String {
    match &message["content"] {
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Array(parts) => parts
            .iter()
            .filter_map(|p| p["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// A message of the person (not a screen update the server adds after actions).
fn is_instruction(message: &serde_json::Value) -> bool {
    message["role"] == "user" && !message_text(message).starts_with("The screen now")
}

/// The instructions among the messages, oldest first.
fn instructions(messages: &serde_json::Value) -> Vec<String> {
    messages
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| is_instruction(m))
        .map(message_text)
        .collect()
}

fn acted_since_last_instruction(messages: &serde_json::Value) -> bool {
    let list = messages.as_array().unwrap();
    let last = list.iter().rposition(is_instruction).map_or(0, |i| i + 1);
    list[last..].iter().any(|m| m["role"] == "tool")
}

enum Reply {
    Act {
        element: u32,
    },
    Text {
        pieces: Vec<&'static str>,
        pause: Duration,
    },
}

impl FakeModel {
    async fn start() -> FakeModel {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let requests: Arc<Mutex<Vec<ModelRequest>>> = Arc::default();
        let log = requests.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                tokio::spawn(serve(stream, log.clone()));
            }
        });
        FakeModel { port, requests }
    }

    fn base_url(&self) -> String {
        format!("http://127.0.0.1:{}/v1", self.port)
    }
}

fn reply_for(messages: &serde_json::Value) -> Reply {
    let said = instructions(messages);
    let newest = said.last().cloned().unwrap_or_default();
    if acted_since_last_instruction(messages) {
        return Reply::Text {
            pieces: vec!["Done."],
            pause: Duration::ZERO,
        };
    }
    if newest.contains("slowly") {
        return Reply::Text {
            pieces: vec!["Looking "; 40],
            pause: Duration::from_millis(100),
        };
    }
    Reply::Act {
        element: if newest.contains("Cancel") { 2 } else { 1 },
    }
}

async fn serve(mut stream: tokio::net::TcpStream, log: Arc<Mutex<Vec<ModelRequest>>>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut data = Vec::new();
    let mut buffer = [0u8; 65536];
    let (head_end, length) = loop {
        let Ok(n) = stream.read(&mut buffer).await else {
            return;
        };
        if n == 0 {
            return;
        }
        data.extend_from_slice(&buffer[..n]);
        if let Some(end) = data.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&data[..end]).to_lowercase();
            let length = head
                .lines()
                .find_map(|l| l.strip_prefix("content-length:"))
                .map_or(0, |v| v.trim().parse().unwrap());
            break (end + 4, length);
        }
    };
    while data.len() < head_end + length {
        let Ok(n) = stream.read(&mut buffer).await else {
            return;
        };
        if n == 0 {
            return;
        }
        data.extend_from_slice(&buffer[..n]);
    }
    // Only the chat endpoint is scripted (the server's account check may ask for other things).
    let request_line =
        String::from_utf8_lossy(&data[..data.iter().position(|&b| b == b'\r').unwrap_or(0)])
            .to_string();
    if !request_line.starts_with("POST ") || !request_line.contains("/chat/completions") {
        let _ = stream
            .write_all(b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n")
            .await;
        return;
    }
    let Ok(body) = serde_json::from_slice::<serde_json::Value>(&data[head_end..head_end + length])
    else {
        return;
    };
    let index = {
        let mut log = log.lock().unwrap();
        log.push(ModelRequest {
            arrived: Instant::now(),
            answered: None,
            messages: body["messages"].clone(),
        });
        log.len() - 1
    };
    let event = |delta: serde_json::Value| {
        format!(
            "data: {}\n\n",
            serde_json::json!({"choices": [{"delta": delta}]})
        )
    };
    let mut out = String::from(
        "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n",
    );
    match reply_for(&body["messages"]) {
        Reply::Act { element } => {
            let arguments =
                serde_json::json!({"actions": [{"type": "click", "element": element}]}).to_string();
            out += &event(
                serde_json::json!({"tool_calls": [{"index": 0, "id": "call-1", "function": {"name": "act", "arguments": arguments}}]}),
            );
            out += "data: [DONE]\n\n";
            if stream.write_all(out.as_bytes()).await.is_err() {
                return;
            }
        }
        Reply::Text { pieces, pause } => {
            if stream.write_all(out.as_bytes()).await.is_err() {
                return;
            }
            for piece in pieces {
                if stream
                    .write_all(event(serde_json::json!({"content": piece})).as_bytes())
                    .await
                    .is_err()
                {
                    return; // the server dropped the answer (a correction came)
                }
                tokio::time::sleep(pause).await;
            }
            if stream.write_all(b"data: [DONE]\n\n").await.is_err() {
                return;
            }
        }
    }
    let _ = stream.shutdown().await;
    log.lock().unwrap()[index].answered = Some(Instant::now());
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

#[tokio::test(flavor = "multi_thread")]
async fn the_live_assistant_acts_takes_a_correction_and_keeps_a_record() {
    let model = FakeModel::start().await;
    let base_url = model.base_url();
    let server = Server::start_with_env(&[
        ("DEEPINFRA_ACCOUNTS", "chat"),
        ("DEEPINFRA_CHAT_BASE_URL", &base_url),
        ("DEEPINFRA_CHAT_API_KEY", "test-key"),
        ("DEEPINFRA_CHAT_MODEL", "scripted"),
    ]);
    let (shown, events, _) = client(&server, "shown", device("core-test-shown", "Shown"));
    sign_in(&shown).await;
    let host = Arc::new(FakeHost::default());
    host.quick_act.store(true, Ordering::SeqCst);
    shown.set_host(Some(host.clone()));
    wait_online_with_device_control(&shown, &events);
    let account = shown
        .accounts()
        .await
        .unwrap()
        .into_iter()
        .find(|a| a.provider == "deepinfra")
        .expect("the scripted account");

    // 1. An instruction: look, one act, "Done.", idle.
    let started = Instant::now();
    let assist = shown
        .assist_start("core-test-shown", Some(&account.id), None, "Press OK")
        .await
        .unwrap();
    let wait_idle = |what: &str| {
        events.wait_for(what, WAIT, |e| match e {
            Event::Assist {
                assist: id,
                event: AssistEvent::Idle { error },
            } if *id == assist => Some(error.clone()),
            _ => None,
        })
    };
    assert_eq!(wait_idle("the first instruction to be done"), None);
    let calls = host.calls.lock().unwrap().clone();
    assert!(
        matches!(&calls[..], [Call::Look { .. }, Call::Act { actions, .. }] if actions[0] == agenthub_core::Action::Click {
        at: agenthub_core::Target::Element(1), button: MouseButton::Left, count: 1 }),
        "{calls:?}"
    );
    let requests = model.requests.lock().unwrap().clone();
    let times = host.call_times.lock().unwrap().clone();
    let (look, act) = (times[0], times[1]);
    let model_time = requests[0].answered.unwrap() - requests[0].arrived;
    let to_first_action = act.0 - started - model_time;
    let start_to_look = look.0 - started;
    let look_to_model = requests[0].arrived - look.1;
    let model_to_act = act.0 - requests[0].answered.unwrap();
    let act_to_model = requests[1].arrived - act.1;
    println!(
        "assistant: instruction to first action {:.1} ms without the model ({:.1} ms to the look, {:.1} ms look to model, {:.1} ms model to act); act answered to next model request {:.1} ms",
        ms(to_first_action),
        ms(start_to_look),
        ms(look_to_model),
        ms(model_to_act),
        ms(act_to_model)
    );

    // 2. A correction while the answer is being written: the slow answer is dropped and asked again with it.
    shown.assist_say(&assist, "Press OK slowly").unwrap();
    events.wait_for("the slow answer to start", WAIT, |e| match e {
        Event::Assist {
            assist: id,
            event: AssistEvent::Delta { .. },
        } if *id == assist => Some(()),
        _ => None,
    });
    let corrected_at = Instant::now();
    shown
        .assist_say(&assist, "No, press Cancel instead")
        .unwrap();
    let mut seen = Vec::new();
    let idle = events.wait_for("the corrected instruction to be done", WAIT, |e| match e {
        Event::Assist {
            assist: id,
            event: AssistEvent::Idle { error },
        } if *id == assist => Some(error.clone()),
        Event::Assist { event, .. } => {
            seen.push(format!("{event:?}"));
            None
        }
        _ => None,
    });
    assert_eq!(idle, None);
    let calls = host.calls.lock().unwrap().clone();
    let acts: Vec<_> = calls
        .iter()
        .filter_map(|c| match c {
            Call::Act { actions, .. } => Some(actions[0].clone()),
            _ => None,
        })
        .collect();
    let asked: Vec<Vec<String>> = model
        .requests
        .lock()
        .unwrap()
        .iter()
        .map(|r| instructions(&r.messages))
        .collect();
    assert_eq!(
        acts.len(),
        2,
        "the slow answer led to no action: {calls:?}\nmodel asked with: {asked:?}\nevents: {seen:?}"
    );
    assert!(
        matches!(
            acts[1],
            agenthub_core::Action::Click {
                at: agenthub_core::Target::Element(2),
                ..
            }
        ),
        "{acts:?}"
    );
    let requests = model.requests.lock().unwrap().clone();
    let asked_again = requests
        .iter()
        .find(|r| r.arrived > corrected_at)
        .expect("asked again");
    println!(
        "assistant: correction to the model being asked again {:.1} ms",
        ms(asked_again.arrived - corrected_at)
    );
    assert!(
        instructions(&asked_again.messages)
            .iter()
            .any(|t| t.contains("Cancel instead"))
    );

    // 3. Stop, and the record in the person's project "Assistant".
    shown.assist_stop(&assist).unwrap();
    events.wait_for("the assistant to stop", WAIT, |e| match e {
        Event::Assist {
            assist: id,
            event: AssistEvent::Stopped { .. },
        } if *id == assist => Some(()),
        _ => None,
    });
    let project = shown
        .projects()
        .await
        .unwrap()
        .into_iter()
        .find(|p| p.name == "Assistant")
        .expect("the Assistant project");
    let conversation = shown
        .conversations(&project.id)
        .await
        .unwrap()
        .into_iter()
        .next()
        .expect("the recorded conversation");
    shown.open_conversation(&conversation.id).await.unwrap();
    let recorded = events.wait_for("the recorded turns", WAIT, |e| match e {
        Event::Conversation {
            id,
            change: agenthub_core::ConversationChange::Newest(page),
        } if *id == conversation.id => Some(page.turns.clone()),
        _ => None,
    });
    let prompts: Vec<String> = recorded.iter().map(|t| t.prompt.to_string()).collect();
    assert_eq!(prompts.len(), 2, "{prompts:?}");
    assert_eq!(prompts[0], "Press OK");
    assert!(
        prompts[1].contains("slowly") && prompts[1].contains("Cancel instead"),
        "{prompts:?}"
    );
    assert!(
        recorded
            .iter()
            .all(|t| t.status == agenthub_core::api::Status::Done)
    );
}

/// A WebSocket upgrade (the device link), not one of the API reads the client also makes.
fn is_upgrade(request: &[u8]) -> bool {
    String::from_utf8_lossy(request)
        .to_ascii_lowercase()
        .contains("upgrade: websocket")
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_without_the_device_link_is_unavailable_and_not_stormed() {
    // An older server: HTTP works, the upgrade is answered with a plain 404.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let attempts = Arc::new(AtomicU32::new(0));
    let counted = attempts.clone();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let mut buffer = [0u8; 4096];
            let n = stream.read(&mut buffer).await.unwrap_or(0);
            if is_upgrade(&buffer[..n]) {
                counted.fetch_add(1, Ordering::SeqCst);
            }
            let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\ncontent-length: 9\r\nconnection: close\r\n\r\nNot Found").await;
        }
    });
    let data_dir = std::env::temp_dir().join(format!(
        "agenthub-unavailable-{}-{port}",
        std::process::id()
    ));
    agenthub_core::SecretStore::set(
        &agenthub_core::FileSecretStore::new(data_dir.join("secrets")),
        "session",
        "saved.login",
    )
    .unwrap();
    let (sender, receiver) = std::sync::mpsc::channel();
    let sender = Mutex::new(sender);
    let config = agenthub_core::ClientConfig::new(
        format!("http://127.0.0.1:{port}/").parse().unwrap(),
        data_dir.clone(),
        device("core-test-old", "Old"),
    );
    let client = agenthub_core::Client::new(config, move |event| {
        let _ = sender.lock().unwrap().send(event);
    })
    .unwrap();
    let reason = loop {
        match receiver.recv_timeout(WAIT).expect("a connection state") {
            Event::Connection(ConnectionState::Unavailable { reason }) => break reason,
            Event::Connection(ConnectionState::Offline { reason }) => {
                panic!("reported as offline: {reason}")
            }
            _ => {}
        }
    };
    assert!(reason.contains("no device link"), "{reason}");
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(
        attempts.load(Ordering::SeqCst),
        1,
        "no retries right after the server's own refusal"
    );
    drop(client);
    let _ = std::fs::remove_dir_all(data_dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_that_hangs_up_on_the_device_link_is_unavailable_after_two_tries() {
    // The current main: it takes the connection and closes it for any WebSocket path it does not know.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let attempts = Arc::new(AtomicU32::new(0));
    let counted = attempts.clone();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            use tokio::io::AsyncReadExt;
            let mut buffer = [0u8; 4096];
            let n = stream.read(&mut buffer).await.unwrap_or(0);
            if is_upgrade(&buffer[..n]) {
                counted.fetch_add(1, Ordering::SeqCst);
            }
            drop(stream);
        }
    });
    let data_dir =
        std::env::temp_dir().join(format!("agenthub-hangup-{}-{port}", std::process::id()));
    agenthub_core::SecretStore::set(
        &agenthub_core::FileSecretStore::new(data_dir.join("secrets")),
        "session",
        "saved.login",
    )
    .unwrap();
    let (sender, receiver) = std::sync::mpsc::channel();
    let sender = Mutex::new(sender);
    let config = agenthub_core::ClientConfig::new(
        format!("http://127.0.0.1:{port}/").parse().unwrap(),
        data_dir.clone(),
        device("core-test-old", "Old"),
    );
    let client = agenthub_core::Client::new(config, move |event| {
        let _ = sender.lock().unwrap().send(event);
    })
    .unwrap();
    let reason = loop {
        if let Event::Connection(ConnectionState::Unavailable { reason }) =
            receiver.recv_timeout(WAIT).expect("a connection state")
        {
            break reason;
        }
    };
    assert!(reason.contains("no device link"), "{reason}");
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(
        attempts.load(Ordering::SeqCst),
        2,
        "one retry for a possible restart, then quiet"
    );
    drop(client);
    let _ = std::fs::remove_dir_all(data_dir);
}

/// Connection states of a client whose server sits behind a proxy: the proxy answers every WebSocket upgrade with 502
/// (the server behind it hangs up), and `/api/meta` with `meta_status`. Ends after `wanted` or `patience`.
async fn states_behind_a_proxy(
    meta_status: &'static str,
    patience: Duration,
    wanted: impl Fn(&ConnectionState) -> bool,
) -> Vec<ConnectionState> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut buffer = [0u8; 4096];
                let n = stream.read(&mut buffer).await.unwrap_or(0);
                let status = if is_upgrade(&buffer[..n]) {
                    "502 Bad Gateway"
                } else {
                    meta_status
                };
                let answer = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}"
                );
                let _ = stream.write_all(answer.as_bytes()).await;
            });
        }
    });
    let data_dir =
        std::env::temp_dir().join(format!("agenthub-proxy-{}-{port}", std::process::id()));
    agenthub_core::SecretStore::set(
        &agenthub_core::FileSecretStore::new(data_dir.join("secrets")),
        "session",
        "saved.login",
    )
    .unwrap();
    let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
    let config = agenthub_core::ClientConfig::new(
        format!("http://127.0.0.1:{port}/").parse().unwrap(),
        data_dir.clone(),
        device("core-test-proxy", "Proxy"),
    );
    let client = agenthub_core::Client::new(config, move |event| {
        if let Event::Connection(state) = event {
            let _ = sender.send(state);
        }
    })
    .unwrap();
    let mut seen = Vec::new();
    let _ = tokio::time::timeout(patience, async {
        while let Some(state) = receiver.recv().await {
            let done = wanted(&state);
            seen.push(state);
            if done {
                break;
            }
        }
    })
    .await;
    drop(client);
    let _ = std::fs::remove_dir_all(data_dir);
    seen
}

#[tokio::test(flavor = "multi_thread")]
async fn a_proxys_502_for_the_device_link_alone_means_chat_only() {
    let unavailable = |s: &ConnectionState| matches!(s, ConnectionState::Unavailable { .. });
    let seen = states_behind_a_proxy("200 OK", WAIT, unavailable).await;
    assert!(seen.last().is_some_and(unavailable), "{seen:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_proxys_502_for_everything_means_offline() {
    let unavailable = |s: &ConnectionState| matches!(s, ConnectionState::Unavailable { .. });
    let seen = states_behind_a_proxy("502 Bad Gateway", Duration::from_secs(4), unavailable).await;
    let offline = seen
        .iter()
        .filter(|s| matches!(s, ConnectionState::Offline { .. }));
    assert!(offline.count() >= 2, "it keeps trying: {seen:?}");
    assert!(!seen.iter().any(unavailable), "{seen:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_login_redirected_to_another_address_is_not_followed() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    // Where a hostile redirect points: it must never see the password.
    let elsewhere = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let elsewhere_port = elsewhere.local_addr().unwrap().port();
    let reached = Arc::new(AtomicU32::new(0));
    let counted = reached.clone();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = elsewhere.accept().await {
            counted.fetch_add(1, Ordering::SeqCst);
            let _ = stream
                .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\n{}")
                .await;
        }
    });
    // The server the client talks to answers the login with a 307 that keeps the body.
    let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = server.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = server.accept().await {
            let mut buffer = [0u8; 4096];
            let n = stream.read(&mut buffer).await.unwrap_or(0);
            let answer = if is_upgrade(&buffer[..n]) {
                "HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
                    .to_string()
            } else {
                format!(
                    "HTTP/1.1 307 Temporary Redirect\r\nLocation: http://127.0.0.1:{elsewhere_port}/api/auth/login\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
                )
            };
            let _ = stream.write_all(answer.as_bytes()).await;
        }
    });
    let data_dir =
        std::env::temp_dir().join(format!("agenthub-redirect-{}-{port}", std::process::id()));
    let config = agenthub_core::ClientConfig::new(
        format!("http://127.0.0.1:{port}/").parse().unwrap(),
        data_dir.clone(),
        device("core-test-redirect", "R"),
    );
    let client = agenthub_core::Client::new(config, |_| {}).unwrap();
    let refused = client.login("admin", "the password").await;
    let named = format!("127.0.0.1:{elsewhere_port}");
    assert!(
        matches!(&refused, Err(Error::Refused(message)) if message.contains(&named)),
        "{refused:?}"
    );
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        reached.load(Ordering::SeqCst),
        0,
        "the other address never got the request"
    );
    drop(client);
    let _ = std::fs::remove_dir_all(data_dir);
}
