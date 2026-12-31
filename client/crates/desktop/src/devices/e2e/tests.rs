use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use agenthub_core::api::Status;
use std::io::{Read, Write};

use agenthub_core::{AssistEvent, Call, Client, ConnectionState, Error, Event, InputEvent, MouseButton, Platform, ScreenSize, SessionEvent, SessionKind};
use agenthub_testkit::{Events, Server, device, run_token, sign_in};
use gpui::{Bounds, KeyDownEvent, Keystroke, Modifiers, point, px, size};
use pollster::block_on;

use super::fake_host::FakeHost;
use super::fake_agent::{self, CORRECTED_WORDS, DONE_WORDS, FIRST_WORDS, WORKING_WORDS};
use crate::devices::assistant::model::{Phase, Session, Step};
use crate::devices::screen::fit::{Scale, place};
use crate::devices::screen::keyboard::{KeyPress, Keyboard};
use crate::devices::screen::pictures::TilePictures;
use crate::devices::screen::source::ScreenSource;

const WAIT: Duration = Duration::from_secs(15);
const SIZE: ScreenSize = ScreenSize { width: 320, height: 200 };
const SHOWN: &str = "desktop-test-shown";
const VIEWER: &str = "desktop-test-viewer";

/// How long the server waits for a person to approve an agent run, shortened from two minutes.
const APPROVE_TIMEOUT: Duration = Duration::from_millis(1500);
/// The live assistant's account, an OpenAI-compatible endpoint played by [`fake_agent`].
const AGENT_ACCOUNT: &str = "deepinfra:chat";

fn server() -> Server {
    let agent = format!("http://127.0.0.1:{}/v1", fake_agent::start());
    let approve = APPROVE_TIMEOUT.as_millis().to_string();
    Server::start_with_env(&[
        ("DEEPINFRA_ACCOUNTS", "chat"),
        ("DEEPINFRA_CHAT_BASE_URL", &agent),
        ("DEEPINFRA_CHAT_API_KEY", "chat-key"),
        ("DEEPINFRA_CHAT_MODEL", "fake-model"),
        ("DEVICE_APPROVE_TIMEOUT_MS", &approve),
    ])
}

fn client(server: &Server, id: &str, name: &str) -> (Client, Arc<Events>) {
    let (client, events, _) = agenthub_testkit::client(server, id, device(id, name));
    block_on(sign_in(&client));
    events.wait_for("the device socket to be online", WAIT, |e| matches!(e, Event::Connection(ConnectionState::Online)).then_some(()));
    (client, events)
}

/// An agent's `look` through the automation API, as `agenthub device look` sends it; returns the status and body.
fn agent_look(server: &Server, token: &str) -> (u16, String) {
    let mut stream = std::net::TcpStream::connect(("127.0.0.1", server.port)).unwrap();
    let path = format!("/api/automation/devices/{SHOWN}/look");
    write!(stream, "POST {path} HTTP/1.0\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: 2\r\nx-agenthub-project-token: {token}\r\n\r\n{{}}").unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).unwrap();
    let status = answer.split(' ').nth(1).and_then(|s| s.parse().ok()).unwrap_or(0);
    (status, answer.split_once("\r\n\r\n").map(|(_, body)| body.to_owned()).unwrap_or_default())
}

/// A device showing the fake screen, and another one to view it.
struct Pair {
    server: Server,
    shown: Client,
    shown_events: Arc<Events>,
    host: Arc<FakeHost>,
    viewer: Client,
    viewer_events: Arc<Events>,
}

fn pair() -> Pair {
    let server = server();
    let (shown, shown_events) = client(&server, SHOWN, "Shown");
    let host = Arc::new(FakeHost::new(SIZE));
    shown.set_host(Some(host.clone()));
    let (viewer, viewer_events) = client(&server, VIEWER, "Viewer");
    Pair { server, shown, shown_events, host, viewer, viewer_events }
}

/// What the screen window does with each picture: takes the changes, makes the touched tiles, puts them in place and,
/// once they are drawn, says so.
fn show_next_picture(source: &dyn ScreenSource, pictures: &mut TilePictures, events: &Events) {
    events.wait_for("a picture", WAIT, |e| matches!(e, Event::Session(SessionEvent::Picture { .. })).then_some(()));
    let update = pictures.updated(source.size(), &source.take_changes());
    pictures.apply(update);
    source.presented();
}

fn has_white_row(pictures: &TilePictures) -> bool {
    pictures.tiles().iter().any(|tile| tile.as_bytes(0).is_some_and(|bytes| bytes.as_chunks::<4>().0.iter().any(|p| p[0] > 200)))
}

fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + WAIT;
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn key_down(key: &str, modifiers: Modifiers) -> KeyDownEvent {
    KeyDownEvent { keystroke: Keystroke { modifiers, key: key.into(), key_char: None }, is_held: false, prefer_character_input: false }
}

fn keys(press: KeyPress) -> Vec<InputEvent> {
    let KeyPress::Keys(events) = press else { panic!("a key without text was left to the input handler") };
    events
}

#[test]
#[cfg_attr(not(feature = "repository-tests"), ignore = "needs the AgentHub repository around client/ (feature repository-tests)")]
fn a_viewer_sees_the_screen_in_tiles_controls_it_and_closes_it() {
    let p = pair();
    let screen: Arc<dyn ScreenSource> = Arc::new(block_on(p.viewer.open_device(SHOWN, true)).unwrap());
    assert_eq!(screen.size(), SIZE);
    let mut pictures = TilePictures::black(SIZE);
    for _ in 0..4 {
        show_next_picture(screen.as_ref(), &mut pictures, &p.viewer_events);
    }
    assert!(has_white_row(&pictures), "the fake screen's white bar reached the tiles");
    let after_acks = p.host.frames.load(Ordering::SeqCst);
    assert!(after_acks >= 4, "acknowledged pictures let the device send more ({after_acks})");
    let indicator = p.host.sessions.lock().unwrap().clone();
    assert_eq!(indicator.iter().map(|s| (s.from.as_str(), s.kind)).collect::<Vec<_>>(), [("Viewer", SessionKind::Control)]);

    // A click where the window shows remote pixel (160, 100), Cmd+C, then Shift+Down and the window losing focus.
    let area = Bounds { origin: point(px(0.), px(44.)), size: size(px(640.), px(400.)) };
    let placement = place(SIZE, area, Scale::Fit, 2., None);
    let (x, y) = placement.to_remote(point(px(320.), px(244.)), SIZE).unwrap();
    let mut keyboard = Keyboard::new(Platform::Mac, Platform::Mac);
    let cmd = Modifiers { platform: true, ..Modifiers::default() };
    let shift = Modifiers { shift: true, ..Modifiers::default() };
    let mut sent = vec![InputEvent::Down { x, y, button: MouseButton::Left }, InputEvent::Up { x, y, button: MouseButton::Left }];
    sent.extend(keys(keyboard.key_down(&key_down("c", cmd))));
    sent.extend(keyboard.key_up(&Keystroke { modifiers: cmd, key: "c".into(), key_char: None }));
    sent.extend(keyboard.modifiers_changed(&Modifiers::default()).events);
    sent.extend(keys(keyboard.key_down(&key_down("down", shift))));
    sent.extend(keyboard.release_all());
    screen.input(&sent).unwrap();
    wait_until("the input to arrive", || p.host.inputs.lock().unwrap().len() == sent.len());
    let key = |code: &str, down| InputEvent::Key { code: code.into(), down };
    assert_eq!(*p.host.inputs.lock().unwrap(), [
        InputEvent::Down { x: 160, y: 100, button: MouseButton::Left },
        InputEvent::Up { x: 160, y: 100, button: MouseButton::Left },
        key("MetaLeft", true),
        key("KeyC", true),
        key("KeyC", false),
        key("MetaLeft", false),
        key("ShiftLeft", true),
        key("ArrowDown", true),
        key("ArrowDown", false),
        key("ShiftLeft", false),
    ]);

    screen.close();
    p.shown_events.wait_for("the session to end on the shown device", WAIT, |e| match e {
        Event::Session(SessionEvent::Hosting(sessions)) if sessions.is_empty() => Some(()),
        _ => None,
    });
    wait_until("the capture to stop", || !p.host.is_capturing());
}

#[test]
#[cfg_attr(not(feature = "repository-tests"), ignore = "needs the AgentHub repository around client/ (feature repository-tests)")]
fn refusals_ends_and_a_lost_device_say_why() {
    let p = pair();
    p.shown.set_device(false, false);
    std::thread::sleep(Duration::from_millis(300));
    let refused = block_on(p.viewer.open_device(SHOWN, false));
    let Err(Error::Refused(reason)) = refused else { panic!("{refused:?}") };
    assert!(reason.contains("Allow control"), "the window says why: {reason}");

    p.shown.set_device(true, false);
    std::thread::sleep(Duration::from_millis(300));
    let screen = block_on(p.viewer.open_device(SHOWN, false)).unwrap();
    assert!(!screen.control(), "a watch-only session");
    assert!(matches!(screen.input(&[InputEvent::Move { x: 1, y: 1 }]), Err(Error::Refused(_))));
    let hosted = p.shown.hosted_sessions();
    p.shown.end_hosted_session(hosted[0].id).unwrap();
    let reason = p.viewer_events.wait_for("the session to close", WAIT, |e| match e {
        Event::Session(SessionEvent::Closed { session, reason }) if *session == screen.session() => Some(reason.clone()),
        _ => None,
    });
    assert!(!reason.is_empty());

    let screen = block_on(p.viewer.open_device(SHOWN, true)).unwrap();
    drop(p.shown);
    let reason = p.viewer_events.wait_for("the session to close with the lost device", WAIT, |e| match e {
        Event::Session(SessionEvent::Closed { session, reason }) if *session == screen.session() => Some(reason.clone()),
        _ => None,
    });
    assert!(!reason.is_empty(), "the window says why the screen went away");
    drop(p.server);
}

#[test]
#[cfg_attr(not(feature = "repository-tests"), ignore = "needs the AgentHub repository around client/ (feature repository-tests)")]
fn a_lost_server_connection_closes_the_screen_and_says_why() {
    let mut p = pair();
    let screen = block_on(p.viewer.open_device(SHOWN, true)).unwrap();
    p.server.kill();
    let reason = p.viewer_events.wait_for("the session to close with the connection", WAIT, |e| match e {
        Event::Session(SessionEvent::Closed { session, reason }) if *session == screen.session() => Some(reason.clone()),
        _ => None,
    });
    assert!(!reason.is_empty());
    assert!(matches!(screen.input(&[InputEvent::Move { x: 1, y: 1 }]), Err(Error::NotConnected)), "a closed screen takes no input");
}

#[test]
#[cfg_attr(not(feature = "repository-tests"), ignore = "needs the AgentHub repository around client/ (feature repository-tests)")]
fn an_unanswered_approval_is_withdrawn_and_refuses_the_run() {
    let p = pair();
    let project = block_on(p.shown.create_project("Agents")).unwrap();
    let conversation = block_on(p.shown.create_conversation(&project.id, None)).unwrap();
    let turn = block_on(p.shown.send(&conversation.id, "chunks=400 delay=50", &[], &[])).unwrap();
    let response = turn.responses[0].id.clone();
    p.shown_events.wait_for("the run to start", WAIT, |e| match e {
        Event::Turn { turn: t, .. } if t.id == turn.id && t.responses[0].status == Status::Running => Some(()),
        _ => None,
    });
    let token = run_token(&project.id, &response);
    let look = || agent_look(&p.server, &token);

    let asked = Instant::now();
    wait_until_question_or_answer(&p, &look, asked);
    let again = look();
    assert_ne!(again.0, 200, "no answer is final for the run: {again:?}");
    let approvals = p.host.calls.lock().unwrap().iter().filter(|c| matches!(c, Call::Approve { .. })).count();
    assert_eq!(approvals, 1, "the device is not asked again for the same run");
    block_on(p.shown.cancel(&turn.id)).unwrap();
}

/// Sends the agent's look, checks the question is open while the server waits, and that the timeout withdraws it as
/// a refusal.
fn wait_until_question_or_answer(p: &Pair, look: &(dyn Fn() -> (u16, String) + Sync), asked: Instant) {
    std::thread::scope(|scope| {
        let answer = scope.spawn(look);
        wait_until("the question to open", || p.host.questions.lock().unwrap().current().is_some());
        let (status, body) = answer.join().unwrap();
        assert_ne!(status, 200, "nobody allowed it: {body}");
        assert!(asked.elapsed() >= APPROVE_TIMEOUT, "refused only once the time ran out");
    });
    wait_until("the question to be withdrawn", || p.host.questions.lock().unwrap().current().is_none());
    assert_eq!(p.host.answers.given(), [false], "withdrawn questions count as Refuse");
}

fn wait_for_assist(events: &Events, what: &str, mut pick: impl FnMut(&AssistEvent) -> bool, session: &mut Session) {
    events.wait_for(what, WAIT, |e| match e {
        Event::Assist { assist, event } => {
            session.event(assist, event.clone());
            pick(event).then_some(())
        }
        _ => None,
    });
}

fn said_words(session: &Session) -> Vec<String> {
    session.steps().filter_map(|s| if let Step::Says(text) = s { Some(text.clone()) } else { None }).collect()
}

#[test]
#[cfg_attr(not(feature = "repository-tests"), ignore = "needs the AgentHub repository around client/ (feature repository-tests)")]
fn the_assistant_starts_takes_a_correction_while_it_works_and_stops() {
    let p = pair();
    let mut session = Session::default();
    let text = session.begin("Open notes").unwrap();
    let id = block_on(p.viewer.assist_start(SHOWN, Some(AGENT_ACCOUNT), None, &text)).unwrap();
    session.started(id.clone());
    wait_for_assist(&p.viewer_events, "the first instruction to be done", |e| matches!(e, AssistEvent::Idle { .. }), &mut session);
    assert_eq!(session.phase(), &Phase::Listening);
    assert!(session.steps().any(|s| matches!(s, Step::Did(lines) if lines == &["Click (10, 20)".to_owned()])), "{:?}", session.steps().collect::<Vec<_>>());
    assert!(p.host.calls.lock().unwrap().iter().any(|c| matches!(c, Call::Act { .. })), "the agent acted on the shown device");

    let (to, slow) = session.say("Slow: tidy the desktop").unwrap();
    p.viewer.assist_say(&to, &slow).unwrap();
    wait_for_assist(&p.viewer_events, "the agent to work", |e| matches!(e, AssistEvent::Delta { text } if text == WORKING_WORDS), &mut session);
    let (to, correction) = session.say("Use Safari instead").unwrap();
    assert!(matches!(session.steps().last(), Some(Step::You { correction: true, .. })), "said while it works: a correction");
    p.viewer.assist_say(&to, &correction).unwrap();
    wait_for_assist(&p.viewer_events, "the corrected answer", |e| matches!(e, AssistEvent::Idle { .. }), &mut session);
    let words = said_words(&session).join(" ");
    assert!(words.contains(FIRST_WORDS) && words.contains(DONE_WORDS) && words.contains(CORRECTED_WORDS), "{words}");

    let (to, forever) = session.say("Wait forever").unwrap();
    p.viewer.assist_say(&to, &forever).unwrap();
    wait_for_assist(&p.viewer_events, "the agent to work again", |e| matches!(e, AssistEvent::Delta { text } if text == WORKING_WORDS), &mut session);
    p.viewer.assist_stop(&id).unwrap();
    wait_for_assist(&p.viewer_events, "the assistant to stop", |e| matches!(e, AssistEvent::Stopped { .. }), &mut session);
    assert_eq!(session.phase(), &Phase::Stopped("Stopped".into()));
    assert!(session.say("more").is_err());
}
