#![cfg(unix)]
//! Cloudflare Access in front of a real local AgentHub: a fake Access proxy sends every request without a valid
//! `CF_Authorization` cookie to a login page on `*.cloudflareaccess.com`, and cuts the connections of a cookie when it
//! expires, as Access does at the edge.
use agenthub_testkit as common;

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use agenthub_core::api::{Part, Status};
use agenthub_core::{ConnectionState, Error, Event, TurnChange};
use common::{Server, device, sign_in, words};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::AbortHandle;

const WAIT: Duration = Duration::from_secs(30);
const LOGIN_HOST: &str = "team.cloudflareaccess.com";

#[derive(Default)]
struct Gate {
    valid: HashSet<String>,
    /// Open connections by the cookie that let them through.
    connections: HashMap<String, Vec<AbortHandle>>,
}

struct FakeAccess {
    port: u16,
    gate: Arc<Mutex<Gate>>,
}

impl FakeAccess {
    async fn start(server_port: u16) -> FakeAccess {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let gate: Arc<Mutex<Gate>> = Arc::default();
        let shared = gate.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let gate = shared.clone();
                let task = tokio::spawn(async move { pass(stream, server_port, gate).await });
                drop(task);
            }
        });
        FakeAccess { port, gate }
    }

    fn url(&self) -> url::Url {
        format!("http://127.0.0.1:{}/", self.port).parse().unwrap()
    }

    fn allow(&self, cookie: &str) {
        self.gate.lock().unwrap().valid.insert(cookie.to_string());
    }

    /// The cookie runs out: its connections are cut and it opens nothing any more.
    fn expire(&self, cookie: &str) {
        let mut gate = self.gate.lock().unwrap();
        gate.valid.remove(cookie);
        for connection in gate.connections.remove(cookie).unwrap_or_default() {
            connection.abort();
        }
    }
}

fn access_cookie(head: &str) -> Option<String> {
    let cookies = head.lines().find_map(|l| l.strip_prefix("cookie:").or_else(|| l.strip_prefix("Cookie:")))?;
    cookies.split(';').find_map(|c| c.trim().strip_prefix("CF_Authorization=")).map(str::to_string)
}

/// Lets a connection through to the server when its first request carries a valid cookie; else the login redirect.
async fn pass(mut client: TcpStream, server_port: u16, gate: Arc<Mutex<Gate>>) {
    let mut head = Vec::new();
    let mut buffer = [0u8; 8192];
    while !head.windows(4).any(|w| w == b"\r\n\r\n") {
        match client.read(&mut buffer).await {
            Ok(0) | Err(_) => return,
            Ok(n) => head.extend_from_slice(&buffer[..n]),
        }
    }
    let cookie = access_cookie(&String::from_utf8_lossy(&head)).filter(|c| gate.lock().unwrap().valid.contains(c));
    let Some(cookie) = cookie else {
        let login = format!("https://{LOGIN_HOST}/cdn-cgi/access/login/hub?redirect_url=%2F");
        let answer = format!("HTTP/1.1 302 Found\r\nLocation: {login}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        let _ = client.write_all(answer.as_bytes()).await;
        return;
    };
    let Ok(mut server) = TcpStream::connect(("127.0.0.1", server_port)).await else { return };
    let piping = tokio::spawn(async move {
        if server.write_all(&head).await.is_ok() {
            let _ = tokio::io::copy_bidirectional(&mut client, &mut server).await;
        }
    });
    gate.lock().unwrap().connections.entry(cookie).or_default().push(piping.abort_handle());
}

fn answer_text(turn: &agenthub_core::api::Turn) -> String {
    turn.responses.iter().flat_map(|r| r.parts.iter()).find_map(|p| match p {
        Part::Text { id, text, .. } if id == "answer" => Some(text.to_string()),
        _ => None,
    })
    .unwrap_or_default()
}

fn needs_login(event: &Event) -> bool {
    matches!(event, Event::Connection(ConnectionState::NeedsAccessLogin { url }) if url.host_str() == Some(LOGIN_HOST))
}

#[tokio::test(flavor = "multi_thread")]
async fn access_login_and_an_expired_cookie_in_the_middle_of_a_live_answer() {
    let server = Server::start();
    let access = FakeAccess::start(server.port).await;

    // Through Access: first the login page.
    let (client, events, _) = common::client_with_server(&server, &access.url(), "a", device("core-test-device-a", "A"));
    let refused = client.login(common::ADMIN, common::TEMP_PASSWORD).await;
    assert!(matches!(&refused, Err(Error::NeedsAccessLogin(url)) if url.host_str() == Some(LOGIN_HOST)), "{refused:?}");
    events.wait_for("the Access login", WAIT, |e| needs_login(e).then_some(()));

    // The web view hands over the cookie: everything goes through, the device socket included.
    access.allow("first");
    client.set_access_cookie("first").await.unwrap();
    sign_in(&client).await;
    events.wait_for("the device socket", WAIT, |e| matches!(e, Event::Connection(ConnectionState::Online)).then_some(()));

    // The cookie runs out in the middle of a live answer.
    let project = client.create_project("Access").await.unwrap();
    let conversation = client.create_conversation(&project.id, None).await.unwrap();
    let turn = client.send(&conversation.id, "chunks=80 delay=40", &[], &[]).await.unwrap();
    let mut texts = Vec::new();
    events.wait_for("the answer to start", WAIT, |e| match e {
        Event::Turn { turn: t, .. } if t.id == turn.id && answer_text(t).contains("w010") => Some(()),
        _ => None,
    });
    access.expire("first");
    events.wait_for("the Access login again", WAIT, |e| needs_login(e).then_some(()));
    tokio::time::sleep(Duration::from_millis(500)).await;
    access.allow("second");
    client.set_access_cookie("second").await.unwrap();
    let mut replaced = 0;
    let mut socket_back = false;
    let (status, final_text) = events.wait_for("the answer to finish", WAIT, |e| match e {
        Event::Connection(ConnectionState::Online) => {
            socket_back = true;
            None
        }
        Event::Turn { turn: t, change, .. } if t.id == turn.id => {
            texts.push(answer_text(t));
            match change {
                TurnChange::Finished(status) => Some((status.clone(), answer_text(t))),
                TurnChange::Replaced => {
                    replaced += 1;
                    None
                }
                TurnChange::Parts(_) => None,
            }
        }
        _ => None,
    });
    assert_eq!(status, Status::Done);
    assert_eq!(final_text, words(80));
    let full = words(80);
    assert!(texts.iter().all(|t| full.starts_with(t.as_str())), "every state is a prefix of the answer");
    assert_eq!(replaced, 1, "the stream resumed after the new cookie instead of starting over (only the final snapshot)");
    if !socket_back {
        events.wait_for("the device socket back", WAIT, |e| matches!(e, Event::Connection(ConnectionState::Online)).then_some(()));
    }
}
