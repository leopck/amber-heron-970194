#![cfg(unix)]
//! Requests that never get their answer, against a real local AgentHub behind a proxy that can swallow answers,
//! stop them halfway, stop reading an upload, or go dead on every open connection at once (a laptop that slept, a
//! phone that changed networks). Each test waits out core's real limits (20 s for a request, 30 s for a stalled
//! transfer, 40 s for a silent live answer); they run side by side.
use agenthub_testkit as common;

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use agenthub_core::api::{Part, Status};
use agenthub_core::{Error, Event, TurnChange};
use common::{Server, device, sign_in, words};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{TcpListener, TcpStream};

const REQUEST_LIMIT: Duration = Duration::from_secs(20);
const WAIT: Duration = Duration::from_secs(90);

/// What the proxy does with the answer to one request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Answer {
    Pass,
    /// The request reaches the server; nothing of its answer comes back, and the connection stays open.
    Swallow,
    /// The first bytes of the answer come back, then nothing.
    StopAfter(u64),
    /// The proxy stops reading the request (an upload whose bytes no longer move).
    StopReading,
}

type Decide = Arc<dyn Fn(&str) -> Answer + Send + Sync>;

/// One connection through the proxy.
struct Connection {
    /// Answer bytes still let through to the client (`u64::MAX`: all).
    allowed: AtomicU64,
    /// Nothing moves any more in either direction, as on a connection that died.
    dead: AtomicBool,
}

struct Proxy {
    port: u16,
    connections: Arc<Mutex<Vec<Arc<Connection>>>>,
}

impl Proxy {
    /// `decide` sees each request's first line (`POST /api/… HTTP/1.1`).
    async fn start(
        server_port: u16,
        decide: impl Fn(&str) -> Answer + Send + Sync + 'static,
    ) -> Proxy {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let connections: Arc<Mutex<Vec<Arc<Connection>>>> = Arc::default();
        let (shared, decide): (_, Decide) = (connections.clone(), Arc::new(decide));
        tokio::spawn(async move {
            while let Ok((client, _)) = listener.accept().await {
                let Ok(server) = TcpStream::connect(("127.0.0.1", server_port)).await else {
                    continue;
                };
                let connection = Arc::new(Connection {
                    allowed: AtomicU64::new(u64::MAX),
                    dead: AtomicBool::new(false),
                });
                shared.lock().unwrap().push(connection.clone());
                let (client_read, client_write) = client.into_split();
                let (server_read, server_write) = server.into_split();
                tokio::spawn(requests(
                    client_read,
                    server_write,
                    connection.clone(),
                    decide.clone(),
                ));
                tokio::spawn(answers(server_read, client_write, connection));
            }
        });
        Proxy { port, connections }
    }

    fn url(&self) -> url::Url {
        format!("http://127.0.0.1:{}/", self.port).parse().unwrap()
    }

    /// Every open connection goes dead; new ones work.
    fn kill_open_connections(&self) {
        for connection in self.connections.lock().unwrap().drain(..) {
            connection.dead.store(true, Ordering::SeqCst);
        }
    }
}

fn content_length(head: &str) -> u64 {
    head.lines()
        .filter_map(|l| l.split_once(':'))
        .find(|(name, _)| name.trim().eq_ignore_ascii_case("content-length"))
        .and_then(|(_, value)| value.trim().parse().ok())
        .unwrap_or(0)
}

/// Client to server, one request at a time, so each answer can be treated as `decide` says.
async fn requests(
    mut from: OwnedReadHalf,
    mut to: OwnedWriteHalf,
    connection: Arc<Connection>,
    decide: Decide,
) {
    let mut pending = Vec::new();
    let mut buffer = [0u8; 64 << 10];
    loop {
        let Some(end) = pending
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .map(|p| p + 4)
        else {
            match from.read(&mut buffer).await {
                Ok(0) | Err(_) => return,
                Ok(n) => pending.extend_from_slice(&buffer[..n]),
            }
            continue;
        };
        let head = String::from_utf8_lossy(&pending[..end]).into_owned();
        let answer = decide(head.lines().next().unwrap_or_default());
        if answer == Answer::StopReading {
            std::future::pending::<()>().await;
        }
        connection.allowed.store(
            match answer {
                Answer::Swallow => 0,
                Answer::StopAfter(n) => n,
                _ => u64::MAX,
            },
            Ordering::SeqCst,
        );
        let mut body_left = content_length(&head);
        let first: Vec<u8> = pending.drain(..end).collect();
        let carried = (pending.len() as u64).min(body_left);
        let carried_bytes: Vec<u8> = pending.drain(..carried as usize).collect();
        body_left -= carried;
        if connection.dead.load(Ordering::SeqCst)
            || to.write_all(&first).await.is_err()
            || to.write_all(&carried_bytes).await.is_err()
        {
            return std::future::pending().await;
        }
        while body_left > 0 {
            let n = match from
                .read(&mut buffer[..(body_left.min(64 << 10)) as usize])
                .await
            {
                Ok(0) | Err(_) => return,
                Ok(n) => n,
            };
            if connection.dead.load(Ordering::SeqCst) || to.write_all(&buffer[..n]).await.is_err() {
                return std::future::pending().await;
            }
            body_left -= n as u64;
        }
    }
}

/// Server to client, as far as the connection's `allowed` bytes go; the rest is read and dropped.
async fn answers(mut from: OwnedReadHalf, mut to: OwnedWriteHalf, connection: Arc<Connection>) {
    let mut buffer = [0u8; 64 << 10];
    loop {
        let n = match from.read(&mut buffer).await {
            Ok(0) | Err(_) => return std::future::pending().await,
            Ok(n) => n,
        };
        let allowed = if connection.dead.load(Ordering::SeqCst) {
            0
        } else {
            connection.allowed.load(Ordering::SeqCst)
        };
        let passed = (n as u64).min(allowed);
        if allowed != u64::MAX {
            connection.allowed.store(allowed - passed, Ordering::SeqCst);
        }
        if passed > 0 && to.write_all(&buffer[..passed as usize]).await.is_err() {
            return;
        }
    }
}

/// The first request whose line contains `needle` gets `answer`; everything else passes.
fn once(needle: &'static str, answer: Answer) -> impl Fn(&str) -> Answer + Send + Sync + 'static {
    let used = AtomicBool::new(false);
    move |line| {
        if line.contains(needle) && !used.swap(true, Ordering::SeqCst) {
            return answer;
        }
        Answer::Pass
    }
}

/// `work`, or a failed test once it takes longer than [`WAIT`] (core waiting forever).
async fn within<T>(what: &str, work: impl std::future::Future<Output = T>) -> T {
    tokio::time::timeout(WAIT, work)
        .await
        .unwrap_or_else(|_| panic!("{what} still had no end after {WAIT:?}"))
}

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
async fn a_server_that_never_answers_gives_a_clear_error_in_time() {
    let server = Server::start();
    let proxy = Proxy::start(server.port, |_| Answer::Swallow).await;
    let (client, _events, _) = common::client_with_server(
        &server,
        &proxy.url(),
        "silent",
        device("core-test-silent", "S"),
    );
    let started = Instant::now();
    let refused = within(
        "the sign-in",
        client.login(common::ADMIN, common::TEMP_PASSWORD),
    )
    .await;
    let took = started.elapsed();
    assert_eq!(
        refused.as_ref().err(),
        Some(&Error::TimedOut),
        "{refused:?}"
    );
    assert_eq!(
        refused.unwrap_err().to_string(),
        "The server did not answer in time"
    );
    assert!(
        took >= REQUEST_LIMIT && took < REQUEST_LIMIT + Duration::from_secs(5),
        "{took:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_message_whose_answer_is_lost_is_found_on_the_server_and_not_sent_twice() {
    let server = Server::start();
    let proxy = Proxy::start(server.port, once("/turns HTTP", Answer::Swallow)).await;
    let (client, _events, _) =
        common::client_with_server(&server, &proxy.url(), "lost", device("core-test-lost", "L"));
    sign_in(&client).await;
    let project = client.create_project("Lost").await.unwrap();
    let conversation = client.create_conversation(&project.id, None).await.unwrap();
    let turn = within(
        "the message",
        client.send(&conversation.id, "  chunks=3 delay=10  ", &[], &[]),
    )
    .await
    .expect("the started turn is found");
    let index = client.turn_index(&conversation.id).await.unwrap();
    assert_eq!(index.turns.len(), 1, "sent once: {:?}", index.turns);
    assert_eq!(index.turns[0].id, turn.id);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_list_whose_answer_stops_halfway_is_asked_again_on_a_new_connection() {
    let server = Server::start();
    let proxy = Proxy::start(
        server.port,
        once("GET /api/projects ", Answer::StopAfter(40)),
    )
    .await;
    let (client, _events, _) =
        common::client_with_server(&server, &proxy.url(), "half", device("core-test-half", "H"));
    sign_in(&client).await;
    let project = client.create_project("Halfway").await.unwrap();
    let started = Instant::now();
    let projects = within("the project list", client.projects()).await.unwrap();
    let took = started.elapsed();
    assert!(
        projects.iter().any(|p| p.id == project.id),
        "the server's list, not the empty local one: {projects:?}"
    );
    assert!(
        took >= REQUEST_LIMIT && took < REQUEST_LIMIT + Duration::from_secs(5),
        "{took:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn connections_that_died_in_a_pause_cost_one_wait_and_a_live_answer_resumes() {
    let server = Server::start();
    let proxy = Proxy::start(server.port, |_| Answer::Pass).await;
    let (client, events, _) = common::client_with_server(
        &server,
        &proxy.url(),
        "pause",
        device("core-test-pause", "P"),
    );
    sign_in(&client).await;
    let project = client.create_project("Pause").await.unwrap();
    let conversation = client.create_conversation(&project.id, None).await.unwrap();
    let turn = client
        .send(&conversation.id, "chunks=30 delay=100", &[], &[])
        .await
        .unwrap();
    events.wait_for("the answer to start", WAIT, |e| match e {
        Event::Turn { turn: t, .. } if t.id == turn.id && answer_text(t).contains("w005") => {
            Some(())
        }
        _ => None,
    });

    // The pause: every open connection dies, the live answer's and the pooled ones'.
    proxy.kill_open_connections();
    let started = Instant::now();
    let conversations = within("the conversation list", client.conversations(&project.id))
        .await
        .unwrap();
    let took = started.elapsed();
    assert!(
        conversations.iter().any(|c| c.id == conversation.id),
        "{conversations:?}"
    );
    assert!(
        took < REQUEST_LIMIT + Duration::from_secs(5),
        "at most one wait on a dead connection: {took:?}"
    );

    let final_text = events.wait_for("the answer to finish", WAIT, |e| match e {
        Event::Turn {
            turn: t,
            change: TurnChange::Finished(Status::Done),
            ..
        } if t.id == turn.id => Some(answer_text(t)),
        _ => None,
    });
    assert_eq!(final_text, words(30));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_upload_whose_bytes_stop_moving_continues_on_a_new_connection() {
    let server = Server::start();
    let proxy = Proxy::start(
        server.port,
        once("PUT /api/attachment-uploads/", Answer::StopReading),
    )
    .await;
    let (client, _events, data_dir) = common::client_with_server(
        &server,
        &proxy.url(),
        "upload",
        device("core-test-upload", "U"),
    );
    sign_in(&client).await;
    let project = client.create_project("Upload").await.unwrap();
    let conversation = client.create_conversation(&project.id, None).await.unwrap();
    let path = data_dir.join("big.bin");
    let bytes: Vec<u8> = (0..6u32 << 20).map(|i| (i % 251) as u8).collect();
    std::fs::write(&path, &bytes).unwrap();
    let attachment = within("the upload", client.upload(&conversation.id, &path, |_| {}))
        .await
        .unwrap();
    assert_eq!(attachment.size, bytes.len() as u64);
}
