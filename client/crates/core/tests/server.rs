#![cfg(unix)]
//! The client against a real local AgentHub (see tests/common). Each test boots its own server.
use agenthub_testkit as common;

use std::sync::Arc;
use std::time::Duration;

use agenthub_core::api::{NotificationFilter, NotificationStatus, Part, PixelFormat, Status};
use agenthub_core::{ConversationChange, Error, Event, TurnChange};
use common::{Server, client, client_in, device, sign_in, words};

const TURN_TIMEOUT: Duration = Duration::from_secs(30);

fn answer_text(turn: &agenthub_core::api::Turn) -> String {
    turn.responses
        .iter()
        .flat_map(|r| r.parts.iter())
        .find_map(|p| match p {
            Part::Text { id, text, .. } if id == "answer" => Some(text.to_string()),
            _ => None,
        })
        .unwrap_or_default()
}

#[tokio::test(flavor = "multi_thread")]
async fn signs_in_keeps_the_login_and_signs_out() {
    let server = Server::start();
    let (client, events, data_dir) = client(&server, "a", device("core-test-device-a", "A"));
    assert!(!client.is_signed_in());
    assert!(matches!(client.me().await, Err(Error::SignedOut)));
    sign_in(&client).await;
    assert_eq!(client.me().await.unwrap().username, common::ADMIN);
    let session_file = data_dir.join("secrets/session");
    let mode = std::os::unix::fs::PermissionsExt::mode(
        &std::fs::metadata(&session_file).unwrap().permissions(),
    );
    assert_eq!(mode & 0o777, 0o600);
    drop(client);

    let (again, _) = client_in(&server, &data_dir, device("core-test-device-a", "A"));
    assert!(again.is_signed_in(), "the saved login is restored");
    assert_eq!(again.me().await.unwrap().username, common::ADMIN);
    let meta = again.meta().await.unwrap();
    assert!(meta.accounts.iter().any(|a| a.provider == "claude"));
    again.logout().await.unwrap();
    assert!(!again.is_signed_in());
    assert!(!session_file.exists());
    drop(events);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cut_live_stream_loses_and_repeats_nothing() {
    let server = Server::start();
    let (client, events, _) = client(&server, "a", device("core-test-device-a", "A"));
    sign_in(&client).await;
    let project = client.create_project("Core test").await.unwrap();
    let conversation = client.create_conversation(&project.id, None).await.unwrap();
    let account = client
        .accounts()
        .await
        .unwrap()
        .into_iter()
        .find(|a| a.provider == "claude")
        .expect("the mock account");
    let choice = agenthub_core::api::AccountChoice {
        account: account.id.clone(),
        model: None,
        effort: None,
    };
    let turn = client
        .send(&conversation.id, "chunks=60 delay=40", &[choice], &[])
        .await
        .unwrap();
    assert_eq!(turn.responses[0].account_id, account.id);

    let mut replaced = 0;
    let mut texts = Vec::new();
    let mut cut = false;
    let finished = events.wait_for("the turn to finish", TURN_TIMEOUT, |event| {
        let Event::Turn {
            turn: current,
            change,
            ..
        } = event
        else {
            return None;
        };
        if current.id != turn.id {
            return None;
        }
        let text = answer_text(current);
        if !cut && text.contains("w010") {
            server.drop_streams();
            cut = true;
        }
        match change {
            TurnChange::Replaced => replaced += 1,
            TurnChange::Finished(status) => return Some((status.clone(), current.clone())),
            TurnChange::Parts(_) => {}
        }
        texts.push(text);
        None
    });
    assert!(cut, "the stream was cut while the turn ran");
    assert!(
        server.log().contains("dropping 1 stream connection"),
        "the server cut a stream:\n{}",
        server.log()
    );
    assert_eq!(finished.0, Status::Done);
    assert_eq!(answer_text(&finished.1), words(60));
    // Every state the app saw is a prefix of the answer: nothing lost, nothing twice.
    let full = words(60);
    for text in &texts {
        assert!(
            full.starts_with(text.as_str()),
            "not a prefix of the answer: {text:?}"
        );
    }
    // The first snapshot on connect and the final one: a reconnect that had to start over would add one.
    assert_eq!(
        replaced, 2,
        "the reconnect resumed instead of starting over"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_conversation_opens_from_the_store_then_from_the_server() {
    let server = Server::start();
    let (client, events, data_dir) = client(&server, "a", device("core-test-device-a", "A"));
    sign_in(&client).await;
    let project = client.create_project("Store").await.unwrap();
    let conversation = client
        .create_conversation(&project.id, Some("Kept"))
        .await
        .unwrap();
    for n in [3, 4] {
        let turn = client
            .send(&conversation.id, &format!("chunks={n} delay=5"), &[], &[])
            .await
            .unwrap();
        events.wait_for("the turn to finish", TURN_TIMEOUT, |e| match e {
            Event::Turn {
                turn: t,
                change: TurnChange::Finished(_),
                ..
            } if t.id == turn.id => Some(()),
            _ => None,
        });
    }
    assert!(
        client
            .projects()
            .await
            .unwrap()
            .iter()
            .any(|p| p.id == project.id)
    );
    assert_eq!(
        client.conversations(&project.id).await.unwrap()[0].title,
        "Kept"
    );
    let doomed = client
        .create_conversation(&project.id, Some("Doomed"))
        .await
        .unwrap();
    assert_eq!(
        client
            .rename_conversation(&doomed.id, "Renamed")
            .await
            .unwrap()
            .title,
        "Renamed"
    );
    client.delete_conversation(&doomed.id).await.unwrap();
    let left: Vec<String> = client
        .conversations(&project.id)
        .await
        .unwrap()
        .into_iter()
        .map(|c| c.title)
        .collect();
    assert_eq!(left, ["Kept"]);
    drop(client);

    let (again, events) = client_in(&server, &data_dir, device("core-test-device-a", "A"));
    let local = again.open_conversation(&conversation.id).await.unwrap();
    let texts: Vec<String> = local.turns.iter().map(|t| answer_text(t)).collect();
    assert_eq!(
        texts,
        [words(3), words(4)],
        "the finished turns come from the local store at once"
    );
    let newest = events.wait_for("the server's page", TURN_TIMEOUT, |e| match e {
        Event::Conversation {
            id,
            change: ConversationChange::Newest(page),
        } if *id == conversation.id => Some(page.clone()),
        _ => None,
    });
    assert_eq!(newest.turns.len(), 2);
    assert!(!newest.has_more);
    let earlier = again
        .earlier_turns(&conversation.id, &newest.turns[1].id)
        .await
        .unwrap();
    assert_eq!(
        earlier
            .turns
            .iter()
            .map(|t| t.id.clone())
            .collect::<Vec<_>>(),
        [newest.turns[0].id.clone()]
    );
    drop(again);

    // A device that never saw the conversation: the index fills from the server, then turns load by id.
    let fresh_dir = server.dir.join("client-fresh");
    std::fs::create_dir_all(fresh_dir.join("secrets")).unwrap();
    std::fs::copy(
        data_dir.join("secrets/session"),
        fresh_dir.join("secrets/session"),
    )
    .unwrap();
    let (fresh, events) = client_in(&server, &fresh_dir, device("core-test-device-b", "B"));
    assert!(
        fresh
            .turn_index(&conversation.id)
            .await
            .unwrap()
            .turns
            .is_empty()
    );
    events.wait_for("the index to grow", TURN_TIMEOUT, |e| match e {
        Event::Conversation {
            id,
            change: ConversationChange::IndexGrew,
        } if *id == conversation.id => Some(()),
        _ => None,
    });
    let index = fresh.turn_index(&conversation.id).await.unwrap();
    let ids: Vec<String> = index.turns.iter().map(|t| t.id.clone()).collect();
    assert_eq!(
        ids,
        newest
            .turns
            .iter()
            .map(|t| t.id.clone())
            .collect::<Vec<_>>()
    );
    assert!(
        index
            .turns
            .iter()
            .all(|t| t.status == Status::Done && t.weight > 0)
    );
    let reversed: Vec<String> = ids.iter().rev().cloned().collect();
    let loaded = fresh.turns(&reversed).await.unwrap();
    assert_eq!(
        loaded.iter().map(|t| answer_text(t)).collect::<Vec<_>>(),
        [words(4), words(3)]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn uploads_a_file_and_shows_its_picture() {
    let server = Server::start();
    let (client, _events, data_dir) = client(&server, "a", device("core-test-device-a", "A"));
    sign_in(&client).await;
    let project = client.create_project("Files").await.unwrap();
    let conversation = client.create_conversation(&project.id, None).await.unwrap();
    let picture =
        image::RgbaImage::from_fn(300, 150, |x, _| image::Rgba([(x % 256) as u8, 10, 20, 255]));
    let path = data_dir.join("picture.png");
    picture.save(&path).unwrap();
    let size = std::fs::metadata(&path).unwrap().len();
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let progress = seen.clone();
    let attachment = client
        .upload(&conversation.id, &path, move |sent| {
            progress.lock().unwrap().push(sent)
        })
        .await
        .unwrap();
    assert_eq!(
        (attachment.name.as_str(), attachment.size),
        ("picture.png", size)
    );
    assert_eq!(seen.lock().unwrap().last(), Some(&size));

    let drafts = client.draft_attachments(&conversation.id).await.unwrap();
    assert_eq!(
        drafts.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(),
        [attachment.id.as_str()]
    );
    let preview = attachment.preview_url.clone().expect("a PNG has a preview");
    let shown = client
        .image(&preview, 100, PixelFormat::Bgra)
        .await
        .unwrap();
    assert_eq!(
        (shown.width, shown.height, shown.pixels.len()),
        (100, 50, 100 * 50 * 4)
    );
    assert!(
        data_dir.join("images").read_dir().unwrap().next().is_some(),
        "the picture is kept on disk"
    );
    let copy = data_dir.join("copy.png");
    let marked = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen_marks = marked.clone();
    let mark = move |file: &std::path::Path, from: &url::Url| {
        assert!(
            file.to_string_lossy().ends_with(".part"),
            "marked before the final name"
        );
        seen_marks.lock().unwrap().push(from.path().to_string());
        Ok(())
    };
    let saved = client
        .download(&attachment.url, &copy, |_| {}, mark)
        .await
        .unwrap();
    assert_eq!(
        (saved.bytes, saved.filename.as_deref()),
        (size, Some("picture.png"))
    );
    assert_eq!(std::fs::read(&copy).unwrap(), std::fs::read(&path).unwrap());
    assert_eq!(
        *marked.lock().unwrap(),
        std::slice::from_ref(&attachment.url)
    );
    // Nothing is overwritten, and a failing mark leaves nothing behind.
    let again = client
        .download(&attachment.url, &copy, |_| {}, |_, _| Ok(()))
        .await;
    assert!(matches!(again, Err(Error::Io(_))), "{again:?}");
    assert_eq!(std::fs::read(&copy).unwrap(), std::fs::read(&path).unwrap());
    let unmarked = data_dir.join("unmarked.png");
    let refused = client
        .download(
            &attachment.url,
            &unmarked,
            |_| {},
            |_, _| Err(Error::Io("no mark".into())),
        )
        .await;
    assert!(refused.is_err() && !unmarked.exists());
    assert!(
        !std::fs::read_dir(&data_dir).unwrap().any(|e| e
            .unwrap()
            .file_name()
            .to_string_lossy()
            .ends_with(".part"))
    );
    let elsewhere = client
        .download(
            "https://example.com/x",
            &data_dir.join("x"),
            |_| {},
            |_, _| Ok(()),
        )
        .await;
    assert!(matches!(elsewhere, Err(Error::Refused(_))), "{elsewhere:?}");
    let turn = client
        .send(
            &conversation.id,
            "chunks=2 delay=5",
            &[],
            std::slice::from_ref(&attachment.id),
        )
        .await
        .unwrap();
    assert_eq!(
        turn.attachments
            .iter()
            .map(|a| a.id.clone())
            .collect::<Vec<_>>(),
        [attachment.id]
    );
    assert!(
        client
            .draft_attachments(&conversation.id)
            .await
            .unwrap()
            .is_empty(),
        "a sent file is no longer a draft"
    );
    let extra = client
        .upload(&conversation.id, &path, |_| {})
        .await
        .unwrap();
    client.delete_attachment(&extra.id).await.unwrap();
    assert!(
        client
            .draft_attachments(&conversation.id)
            .await
            .unwrap()
            .is_empty()
    );

    client.logout().await.unwrap();
    assert!(
        !data_dir.join("images").exists(),
        "signing out deletes the cached pictures"
    );
    assert!(
        client
            .open_conversation(&conversation.id)
            .await
            .unwrap()
            .turns
            .is_empty(),
        "and the stored history"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn lists_notifications_and_searches() {
    let server = Server::start();
    let (client, _events, _) = client(&server, "a", device("core-test-device-a", "A"));
    sign_in(&client).await;
    let project = client.create_project("Search").await.unwrap();
    let conversation = client
        .create_conversation(&project.id, Some("Findable title"))
        .await
        .unwrap();
    let hits = client.search("Findable").await.unwrap();
    assert_eq!(
        hits.iter()
            .map(|h| h.conversation_id.clone())
            .collect::<Vec<_>>(),
        [conversation.id]
    );
    let list = client.notifications(NotificationFilter::All).await.unwrap();
    assert_eq!(
        list.unread as usize,
        list.items.iter().filter(|n| n.status.is_unread()).count()
    );
    client.read_all_notifications().await.unwrap();
    assert_eq!(
        client
            .notifications(NotificationFilter::Unread)
            .await
            .unwrap()
            .unread,
        0
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_interrupted_turn_continues_after_the_server_restarts() {
    let mut server = Server::start();
    let (client, events, _) = client(&server, "a", device("core-test-device-a", "A"));
    sign_in(&client).await;
    let project = client.create_project("Restart").await.unwrap();
    let conversation = client.create_conversation(&project.id, None).await.unwrap();
    let turn = client
        .send(&conversation.id, "chunks=300 delay=40", &[], &[])
        .await
        .unwrap();
    events.wait_for("the answer to start", TURN_TIMEOUT, |e| match e {
        Event::Turn { turn: t, .. } if t.id == turn.id && answer_text(t).contains("w005") => {
            Some(())
        }
        _ => None,
    });

    server.kill();
    server.start_again();
    let interrupted = events.wait_for(
        "the turn to end with the server",
        TURN_TIMEOUT,
        |e| match e {
            Event::Turn {
                turn: t,
                change: TurnChange::Finished(status),
                ..
            } if t.id == turn.id => Some(status.clone()),
            _ => None,
        },
    );
    assert_eq!(interrupted, Status::Interrupted, "{}", server.log());

    let continued = client.continue_turn(&turn.id, &[]).await.unwrap();
    assert_ne!(continued.id, turn.id);
    let done = events.wait_for("the continued turn to finish", TURN_TIMEOUT, |e| match e {
        Event::Turn {
            turn: t,
            change: TurnChange::Finished(status),
            ..
        } if t.id == continued.id => Some((status.clone(), answer_text(t))),
        _ => None,
    });
    assert_eq!(done.0, Status::Done);
    assert!(
        done.1.starts_with("w001"),
        "the continued turn answered: {:?}",
        done.1
    );
}

const APNS_TOKEN: &str = "a1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f90";

/// The push token the server keeps for a device, read from its database.
fn stored_push_token(server: &Server, device: &str) -> Option<String> {
    let flags = rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY;
    let db = rusqlite::Connection::open_with_flags(server.database(), flags).unwrap();
    // No row yet: the device has not said hello.
    let row = db.query_row(
        "SELECT push_token FROM devices WHERE id = ?1",
        [device],
        |r| r.get::<_, Option<String>>(0),
    );
    rusqlite::OptionalExtension::optional(row)
        .unwrap()
        .flatten()
}

async fn wait_push_token(server: &Server, device: &str, want: Option<&str>) {
    for _ in 0..300 {
        if stored_push_token(server, device).as_deref() == want {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!(
        "the server's push token for {device} never became {want:?}: {:?}",
        stored_push_token(server, device)
    );
}

fn phone(id: &str) -> agenthub_core::DeviceInfo {
    let mut info = device(id, "Phone");
    info.platform = agenthub_core::Platform::Ios;
    info.push = agenthub_core::PushRegistration::Set(agenthub_core::PushTarget::Apns {
        token: APNS_TOKEN.into(),
        sandbox: true,
    });
    info
}

#[tokio::test(flavor = "multi_thread")]
async fn signing_out_makes_the_server_forget_the_push_token() {
    let server = Server::start();
    let (client, _events, _) = client(&server, "phone", phone("core-test-phone"));
    sign_in(&client).await;
    wait_push_token(&server, "core-test-phone", Some(APNS_TOKEN)).await;
    client.logout().await.unwrap();
    wait_push_token(&server, "core-test-phone", None).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sign_out_while_offline_is_caught_up_after_a_restart() {
    let mut server = Server::start();
    let (client, _events, data_dir) = client(&server, "phone", phone("core-test-phone"));
    sign_in(&client).await;
    wait_push_token(&server, "core-test-phone", Some(APNS_TOKEN)).await;

    server.kill();
    client.logout().await.unwrap();
    assert!(!client.is_signed_in());
    drop(client);
    server.start_again();
    assert_eq!(
        stored_push_token(&server, "core-test-phone").as_deref(),
        Some(APNS_TOKEN),
        "the server heard nothing yet"
    );

    let (_again, _) = client_in(&server, &data_dir, phone("core-test-phone"));
    wait_push_token(&server, "core-test-phone", None).await;
    for _ in 0..100 {
        if !data_dir.join("secrets/push-clear").exists() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the caught-up sign-out is still pending");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_question_arrives_once_and_is_marked_answered() {
    let server = Server::start();
    let (client, events, _) = client(&server, "a", device("core-test-device-a", "A"));
    sign_in(&client).await;
    events.wait_for("the socket", TURN_TIMEOUT, |e| {
        matches!(e, Event::Connection(agenthub_core::ConnectionState::Online)).then_some(())
    });
    let project = client.create_project("Questions").await.unwrap();
    let conversation = client.create_conversation(&project.id, None).await.unwrap();
    client
        .send(&conversation.id, "chunks=2 delay=5 e2e:question", &[], &[])
        .await
        .unwrap();
    let question = events.wait_for("the question", TURN_TIMEOUT, |e| match e {
        Event::Notification(n)
            if n.conversation_id.as_deref() == Some(conversation.id.as_str()) =>
        {
            Some(n.clone())
        }
        _ => None,
    });
    assert_eq!(question.status, NotificationStatus::Unread);

    // Reconnecting brings no second copy; a question made while offline arrives after the reconnect, once.
    client.set_device_connection(false);
    events.wait_for("the socket to close", TURN_TIMEOUT, |e| {
        matches!(
            e,
            Event::Connection(agenthub_core::ConnectionState::Disabled)
        )
        .then_some(())
    });
    let second = client.create_conversation(&project.id, None).await.unwrap();
    let turn = client
        .send(&second.id, "chunks=2 delay=5 e2e:question", &[], &[])
        .await
        .unwrap();
    events.wait_for("the offline turn to finish", TURN_TIMEOUT, |e| match e {
        Event::Turn {
            turn: t,
            change: TurnChange::Finished(_),
            ..
        } if t.id == turn.id => Some(()),
        _ => None,
    });
    client.set_device_connection(true);
    let mut seen = Vec::new();
    events.wait_for("the offline question", TURN_TIMEOUT, |e| match e {
        Event::Notification(n) => {
            seen.push(n.id.clone());
            (n.conversation_id.as_deref() == Some(second.id.as_str())).then_some(())
        }
        _ => None,
    });
    assert!(
        !seen.contains(&question.id),
        "the first question did not arrive again"
    );
    tokio::time::sleep(Duration::from_millis(500)).await;

    // Answering it (the next message) marks it answered, and the app hears so.
    client
        .send(&conversation.id, "chunks=1 delay=5 Yes", &[], &[])
        .await
        .unwrap();
    let answered = events.wait_for("the question to be answered", TURN_TIMEOUT, |e| match e {
        Event::Notification(n) if n.id == question.id => Some(n.status.clone()),
        _ => None,
    });
    assert_eq!(answered, NotificationStatus::Answered);
}

#[tokio::test(flavor = "multi_thread")]
async fn after_a_restart_only_questions_not_yet_told_arrive() {
    let server = Server::start();
    let (client, events, data_dir) = client(&server, "a", device("core-test-device-a", "A"));
    sign_in(&client).await;
    let project = client.create_project("Questions").await.unwrap();
    let first = client
        .create_conversation(&project.id, None)
        .await
        .unwrap()
        .id;
    client
        .send(&first, "chunks=2 delay=5 e2e:question", &[], &[])
        .await
        .unwrap();
    let told = events.wait_for("the first question", TURN_TIMEOUT, |e| match e {
        Event::Notification(n) if n.conversation_id.as_deref() == Some(first.as_str()) => {
            Some(n.id.clone())
        }
        _ => None,
    });
    let conversation = client.create_conversation(&project.id, None).await.unwrap();
    drop(client);

    // While the app is closed, the agent asks again (through another client of the same person).
    let (other, other_events, _) =
        common::client(&server, "other", device("core-test-device-b", "B"));
    sign_in(&other).await;
    let turn = other
        .send(&conversation.id, "chunks=2 delay=5 e2e:question", &[], &[])
        .await
        .unwrap();
    other_events.wait_for("the second question's turn", TURN_TIMEOUT, |e| match e {
        Event::Turn {
            turn: t,
            change: TurnChange::Finished(_),
            ..
        } if t.id == turn.id => Some(()),
        _ => None,
    });

    // The app starts again: the new question arrives once, the one it was told about before does not.
    let (_again, events) = client_in(&server, &data_dir, device("core-test-device-a", "A"));
    let mut seen = Vec::new();
    events.wait_for(
        "the question asked while closed",
        TURN_TIMEOUT,
        |e| match e {
            Event::Notification(n) => {
                seen.push(n.id.clone());
                (n.conversation_id.as_deref() == Some(conversation.id.as_str())).then_some(())
            }
            _ => None,
        },
    );
    tokio::time::sleep(Duration::from_millis(500)).await;
    events.wait_for_none(
        "more notifications",
        Duration::from_millis(500),
        |e| match e {
            Event::Notification(n) => {
                seen.push(n.id.clone());
                Some(())
            }
            _ => None,
        },
    );
    assert!(
        !seen.contains(&told),
        "the question told before the restart did not arrive again: {seen:?}"
    );
    assert_eq!(seen.len(), 1, "{seen:?}");
}

const QUICK_POLL: agenthub_core::PollIntervals = agenthub_core::PollIntervals {
    normal: Duration::from_secs(2),
    power_saving: Duration::from_secs(10),
};

#[tokio::test(flavor = "multi_thread")]
async fn without_the_device_link_questions_are_read_every_interval_once() {
    // The user's server as released: no /device/ws (it hangs up), notifications only through the API.
    let server = Server::start_in(&common::released_tree("df795cc"), &[]);
    let (client, events, _) = common::client_with_config(
        &server,
        "a",
        |c| c.notification_poll = QUICK_POLL,
        &server.url(),
        device("core-test-device-a", "A"),
    );
    sign_in(&client).await;
    events.wait_for("the device link to be unavailable", TURN_TIMEOUT, |e| {
        matches!(
            e,
            Event::Connection(agenthub_core::ConnectionState::Unavailable { .. })
        )
        .then_some(())
    });
    let (other, other_events, _) =
        common::client(&server, "other", device("core-test-device-b", "B"));
    sign_in(&other).await;
    let project = other.create_project("Questions").await.unwrap();
    let conversation = other.create_conversation(&project.id, None).await.unwrap();
    let turn = other
        .send(&conversation.id, "chunks=2 delay=5 e2e:question", &[], &[])
        .await
        .unwrap();
    other_events.wait_for("the question's turn", TURN_TIMEOUT, |e| match e {
        Event::Turn {
            turn: t,
            change: TurnChange::Finished(_),
            ..
        } if t.id == turn.id => Some(()),
        _ => None,
    });
    let asked = std::time::Instant::now();
    let question = events.wait_for("the question", TURN_TIMEOUT, |e| match e {
        Event::Notification(n)
            if n.conversation_id.as_deref() == Some(conversation.id.as_str()) =>
        {
            Some(n.id.clone())
        }
        _ => None,
    });
    assert!(
        asked.elapsed() <= QUICK_POLL.normal + Duration::from_secs(1),
        "within one interval: {:?}",
        asked.elapsed()
    );
    events.wait_for_none(
        "the same question again",
        QUICK_POLL.normal * 3,
        |e| match e {
            Event::Notification(n) if n.id == question => Some(()),
            _ => None,
        },
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_is_polled_while_the_device_link_works() {
    let server = Server::start();
    let proxy = common::CountingProxy::start(server.port, "GET /api/notifications").await;
    let (client, events, _) = common::client_with_config(
        &server,
        "a",
        |c| c.notification_poll = QUICK_POLL,
        &proxy.url(),
        device("core-test-device-a", "A"),
    );
    sign_in(&client).await;
    events.wait_for("the device link", TURN_TIMEOUT, |e| {
        matches!(e, Event::Connection(agenthub_core::ConnectionState::Online)).then_some(())
    });
    tokio::time::sleep(Duration::from_millis(500)).await;
    let at_online = proxy.count();
    assert!(
        at_online >= 1,
        "the catch-up after connecting went through the proxy"
    );
    client.refresh_notifications();
    tokio::time::sleep(QUICK_POLL.normal * 3).await;
    assert_eq!(
        proxy.count(),
        at_online,
        "no reads while the device link brings notifications"
    );

    // The link goes down: reading starts at once and repeats.
    client.set_device_connection(false);
    tokio::time::sleep(QUICK_POLL.normal * 2 + Duration::from_millis(500)).await;
    assert!(
        proxy.count() >= at_online + 2,
        "reads while the link is down: {} after {at_online}",
        proxy.count()
    );
}

/// What an app does with conversation pages: show the newer one. A page that arrives later but is older is dropped.
#[derive(Default)]
struct ShownPage {
    turns: Vec<String>,
    revision: agenthub_core::Revision,
}

impl ShownPage {
    fn show(&mut self, page: &agenthub_core::api::TurnPage) {
        if page.revision.is_newer_than(self.revision) {
            self.turns = page.turns.iter().map(|t| t.id.clone()).collect();
            self.revision = page.revision;
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stored_page_that_arrives_late_never_replaces_the_servers_newer_one() {
    let server = Server::start();
    let (writer, writer_events, writer_dir) =
        client(&server, "writer", device("core-test-device-a", "A"));
    sign_in(&writer).await;
    let project = writer.create_project("Order").await.unwrap();
    let conversation = writer.create_conversation(&project.id, None).await.unwrap();
    for n in [2, 3] {
        let turn = writer
            .send(&conversation.id, &format!("chunks={n} delay=5"), &[], &[])
            .await
            .unwrap();
        writer_events.wait_for("the turn to finish", TURN_TIMEOUT, |e| match e {
            Event::Turn {
                turn: t,
                change: TurnChange::Finished(_),
                ..
            } if t.id == turn.id => Some(()),
            _ => None,
        });
    }

    // A device that opens the conversation for the first time: its store has nothing, the server everything.
    let fresh_dir = server.dir.join("client-fresh");
    std::fs::create_dir_all(fresh_dir.join("secrets")).unwrap();
    std::fs::copy(
        writer_dir.join("secrets/session"),
        fresh_dir.join("secrets/session"),
    )
    .unwrap();
    let (fresh, events) = client_in(&server, &fresh_dir, device("core-test-device-b", "B"));
    let stored = fresh.open_conversation(&conversation.id).await.unwrap();
    assert!(stored.turns.is_empty(), "nothing stored yet");
    let newest = events.wait_for("the server's page", TURN_TIMEOUT, |e| match e {
        Event::Conversation {
            id,
            change: ConversationChange::Newest(page),
        } if *id == conversation.id => Some(page.clone()),
        _ => None,
    });
    assert_eq!(newest.turns.len(), 2);

    // The worst order an app can see them in: the event first, the returned page after it.
    let mut shown = ShownPage::default();
    shown.show(&newest);
    shown.show(&stored);
    assert_eq!(
        shown.turns.len(),
        2,
        "the older stored page must not empty the conversation"
    );
    assert!(newest.revision.is_newer_than(stored.revision));

    // The same for the index: a reading that started later is newer, whenever it arrives.
    let (first, second) = tokio::join!(fresh.turn_index(&conversation.id), async {
        tokio::time::sleep(Duration::from_millis(1)).await;
        fresh.turn_index(&conversation.id).await
    });
    let (first, second) = (first.unwrap(), second.unwrap());
    assert!(second.revision.is_newer_than(first.revision));
    assert_eq!(second.turns.len(), 2);
    let loaded = fresh
        .turns(
            &second
                .turns
                .iter()
                .map(|t| t.id.clone())
                .collect::<Vec<_>>(),
        )
        .await
        .unwrap();
    assert!(
        loaded
            .iter()
            .all(|t| t.revision.is_newer_than(stored.revision))
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_running_turn_read_from_the_store_is_never_older_than_its_live_events() {
    let server = Server::start();
    let (client, events, _) = client(&server, "a", device("core-test-device-a", "A"));
    sign_in(&client).await;
    let project = client.create_project("Live").await.unwrap();
    let conversation = client.create_conversation(&project.id, None).await.unwrap();
    let turn = client
        .send(&conversation.id, "chunks=60 delay=30", &[], &[])
        .await
        .unwrap();
    let live = events.wait_for("the answer to grow", TURN_TIMEOUT, |e| match e {
        Event::Turn { turn: t, .. } if t.id == turn.id && answer_text(t).contains("w010") => {
            Some(t.clone())
        }
        _ => None,
    });
    // The store still has the turn as it was sent; every read gives the live version instead.
    let read = client.turns(std::slice::from_ref(&turn.id)).await.unwrap();
    assert!(
        answer_text(&read[0]).starts_with(&answer_text(&live)),
        "the read is at least as far as the event"
    );
    assert!(!live.revision.is_newer_than(read[0].revision));
    let page = client.open_conversation(&conversation.id).await.unwrap();
    assert!(answer_text(&page.turns[0]).starts_with(&answer_text(&live)));
    client.cancel(&turn.id).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_notification_read_on_another_device_turns_read_here_at_once() {
    let server = Server::start();
    let online = |e: &Event| {
        matches!(e, Event::Connection(agenthub_core::ConnectionState::Online)).then_some(())
    };
    let (here, here_events, _) = client(&server, "here", device("core-test-here", "Here"));
    sign_in(&here).await;
    here_events.wait_for("this device's socket", TURN_TIMEOUT, online);
    let (other, other_events, _) = client(&server, "other", device("core-test-other", "Other"));
    sign_in(&other).await;
    other_events.wait_for("the other device's socket", TURN_TIMEOUT, online);

    let project = here.create_project("Elsewhere").await.unwrap();
    let conversation = here.create_conversation(&project.id, None).await.unwrap();
    here.send(&conversation.id, "chunks=2 delay=5 e2e:question", &[], &[])
        .await
        .unwrap();
    let question = here_events.wait_for("the question", TURN_TIMEOUT, |e| match e {
        Event::Notification(n)
            if n.conversation_id.as_deref() == Some(conversation.id.as_str()) =>
        {
            Some(n.clone())
        }
        _ => None,
    });
    assert_eq!(question.status, NotificationStatus::Unread);

    // Read on the other device: this one hears it over its open link, not at its next reconnect.
    other.read_notification(&question.id).await.unwrap();
    let status = here_events.wait_for(
        "the read status from the other device",
        Duration::from_secs(5),
        |e| match e {
            Event::Notification(n)
                if n.id == question.id && n.status != NotificationStatus::Unread =>
            {
                Some(n.status.clone())
            }
            _ => None,
        },
    );
    assert_eq!(status, NotificationStatus::Read);
}
