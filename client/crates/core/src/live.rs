//! Live turns: `/api/turns/:id/stream` (server-sent events). A cut stream resumes with `Last-Event-ID`, so the
//! server sends only what was missed; changes reach the app at most once a frame (16 ms).
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::StreamExt;
use reqwest::Method;
use serde_json::Value;
use tokio::time::Instant;

use crate::api::Turn;
use crate::error::{Error, Result};
use crate::event::{Event, TurnChange};
use crate::net::http::{EventSink, Http};
use crate::store::Store;
use crate::sync::lock;
use crate::turns::{LiveTurn, PendingChange};

const FRAME: Duration = Duration::from_millis(16);
/// While Cloudflare's browser check stops the app, a live answer is asked for again this rarely.
const CHALLENGE_RETRY: Duration = Duration::from_secs(60);
const FIRST_RETRY: Duration = Duration::from_millis(250);
const MAX_RETRY: Duration = Duration::from_secs(30);
/// The server sends a comment every 15 s; nothing for this long means the stream is dead.
const SILENCE_LIMIT: Duration = Duration::from_secs(40);

/// One server-sent event.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct SseEvent {
    pub(crate) id: Option<String>,
    pub(crate) data: String,
}

/// Splits a byte stream into events. Bytes may arrive cut anywhere, even inside a UTF-8 character.
#[derive(Default)]
pub(crate) struct SseParser {
    buffer: Vec<u8>,
}

impl SseParser {
    pub(crate) fn feed(&mut self, bytes: &[u8]) -> Vec<SseEvent> {
        self.buffer.extend_from_slice(bytes);
        let mut events = Vec::new();
        let mut consumed = 0;
        while let Some(end) = find_blank_line(&self.buffer[consumed..]) {
            let block = &self.buffer[consumed..consumed + end.0];
            if let Some(event) = parse_block(&String::from_utf8_lossy(block)) {
                events.push(event);
            }
            consumed += end.1;
        }
        self.buffer.drain(..consumed);
        events
    }
}

/// (end of the event, start of the next) for the first blank line.
fn find_blank_line(bytes: &[u8]) -> Option<(usize, usize)> {
    let mut at = 0;
    while let Some(newline) = bytes[at..].iter().position(|&b| b == b'\n') {
        let line_end = at + newline;
        let next = line_end + 1;
        let rest = &bytes[next..];
        if rest.first() == Some(&b'\n') {
            return Some((line_end, next + 1));
        }
        if rest.starts_with(b"\r\n") {
            return Some((line_end, next + 2));
        }
        at = next;
    }
    None
}

fn parse_block(block: &str) -> Option<SseEvent> {
    let mut id = None;
    let mut data: Option<String> = None;
    for line in block.lines() {
        let line = line.trim_end_matches('\r');
        let (field, value) = line.split_once(':').unwrap_or((line, ""));
        let value = value.strip_prefix(' ').unwrap_or(value);
        match field {
            "id" => id = Some(value.to_string()),
            "data" => match &mut data {
                Some(existing) => {
                    existing.push('\n');
                    existing.push_str(value);
                }
                None => data = Some(value.to_string()),
            },
            _ => {}
        }
    }
    data.map(|data| SseEvent { id, data })
}

/// Turns being followed, so one turn is never streamed twice, with the newest version of each: reads of the store
/// or the server give that version instead of their older copy of a turn that is still running.
#[derive(Default)]
pub(crate) struct Following {
    turns: Mutex<HashMap<String, Option<Arc<Turn>>>>,
}

impl Following {
    fn start(&self, turn: &str) -> bool {
        let mut turns = lock(&self.turns);
        if turns.contains_key(turn) {
            return false;
        }
        turns.insert(turn.to_string(), None);
        true
    }

    fn update(&self, turn: &Arc<Turn>) {
        if let Some(slot) = lock(&self.turns).get_mut(&turn.id) {
            *slot = Some(turn.clone());
        }
    }

    fn stop(&self, turn: &str) {
        lock(&self.turns).remove(turn);
    }

    /// The followed version of each turn that is being followed; the others as they are.
    pub(crate) fn newest(&self, turns: Vec<Arc<Turn>>) -> Vec<Arc<Turn>> {
        let followed = lock(&self.turns);
        turns
            .into_iter()
            .map(|turn| {
                followed
                    .get(&turn.id)
                    .and_then(Clone::clone)
                    .unwrap_or(turn)
            })
            .collect()
    }
}

pub(crate) struct LiveContext {
    pub(crate) http: Http,
    pub(crate) store: Store,
    pub(crate) events: EventSink,
    pub(crate) following: Following,
}

/// Starts following a turn unless it already is.
pub(crate) fn follow(context: Arc<LiveContext>, conversation: String, turn: String) {
    if !context.following.start(&turn) {
        return;
    }
    tokio::spawn(async move {
        if let Err(e) = stream_turn(&context, &conversation, &turn).await {
            log::warn!("following turn {turn} stopped: {e}");
        }
        context.following.stop(&turn);
    });
}

/// State of one followed turn across reconnects.
struct Follower<'a> {
    context: &'a LiveContext,
    conversation: &'a str,
    live: Option<LiveTurn>,
    last_id: Option<String>,
    /// The last snapshot's JSON, saved to the store when the turn finishes.
    snapshot: Option<Value>,
    pending: PendingChange,
    last_emit: Option<Instant>,
    finished: bool,
    /// A snapshot came after `turn_done`: it is the final state.
    final_snapshot: bool,
}

async fn stream_turn(context: &LiveContext, conversation: &str, turn: &str) -> Result<()> {
    let mut follower = Follower {
        context,
        conversation,
        live: None,
        last_id: None,
        snapshot: None,
        pending: PendingChange::default(),
        last_emit: None,
        finished: false,
        final_snapshot: false,
    };
    let mut failures = 0u32;
    let mut access = context.http.credentials().watch_changes();
    loop {
        access.mark_unchanged();
        match follower.read_stream(turn).await {
            Ok(()) if follower.finished => return follower.finish(turn).await,
            Ok(()) => failures = 0,
            // The app shows the Access login; the stream resumes where it was once the new cookie is there.
            Err(Error::NeedsAccessLogin(_)) => {
                if access.changed().await.is_err() {
                    return Err(Error::Closed);
                }
                continue;
            }
            // Cloudflare's browser check: tried again when the app key changes, else rarely.
            Err(Error::CloudflareChallenge { .. }) => {
                let _ = tokio::time::timeout(CHALLENGE_RETRY, access.changed()).await;
                continue;
            }
            Err(e @ Error::SignedOut) => return Err(e),
            Err(
                e @ Error::Server {
                    status: 400..=499, ..
                },
            ) => return Err(e),
            Err(e) => {
                log::info!("live turn {turn}: {e}; reconnecting");
                failures += 1;
            }
        }
        tokio::time::sleep(
            FIRST_RETRY
                .saturating_mul(1 << failures.min(7))
                .min(MAX_RETRY),
        )
        .await;
    }
}

impl Follower<'_> {
    /// Reads one connection until it ends. Ok: it ended without an error (the turn may still run).
    async fn read_stream(&mut self, turn: &str) -> Result<()> {
        let http = &self.context.http;
        let mut request = http.request(
            Method::GET,
            &http.url(&format!("/api/turns/{turn}/stream"))?,
        );
        if let Some(id) = &self.last_id {
            request = request.header("Last-Event-ID", id);
        }
        let mut body = http.send(request).await?.bytes_stream();
        let mut parser = SseParser::default();
        let mut deadline: Option<Instant> = None;
        loop {
            let flush_at = deadline;
            tokio::select! {
                chunk = tokio::time::timeout(SILENCE_LIMIT, body.next()) => match chunk {
                    Err(_) => return Err(Error::Network("the live turn went silent".into())),
                    Ok(None) => break,
                    Ok(Some(Err(e))) => return Err(e.into()),
                    Ok(Some(Ok(bytes))) => {
                        for event in parser.feed(&bytes) {
                            self.on_event(event)?;
                        }
                        deadline = self.schedule(deadline);
                    }
                },
                () = tokio::time::sleep_until(flush_at.unwrap_or_else(Instant::now)), if flush_at.is_some() => {
                    self.emit();
                    deadline = None;
                }
            }
        }
        self.emit();
        Ok(())
    }

    fn on_event(&mut self, event: SseEvent) -> Result<()> {
        if let Some(id) = event.id {
            self.last_id = Some(id);
        }
        let Ok(value) = serde_json::from_str::<Value>(&event.data) else {
            return Ok(());
        };
        if value.get("type").and_then(Value::as_str) == Some("snapshot") {
            self.snapshot = value.get("turn").cloned();
            let turn = self
                .snapshot
                .as_ref()
                .ok_or_else(|| Error::Protocol("a snapshot without a turn".into()))?;
            self.live = Some(LiveTurn::from_json(turn)?);
            self.final_snapshot = self.finished;
            self.pending.add(TurnChange::Replaced);
            return Ok(());
        }
        let Some(live) = self.live.as_mut() else {
            return Ok(());
        };
        match live.apply(&value) {
            Ok(Some(TurnChange::Finished(_))) => self.finished = true,
            Ok(Some(change)) => self.pending.add(change),
            Ok(None) => {}
            Err(e) => log::warn!("a live update could not be applied: {e}"),
        }
        Ok(())
    }

    /// When the pending change should reach the app: now if a frame passed since the last one.
    fn schedule(&mut self, deadline: Option<Instant>) -> Option<Instant> {
        let due = self
            .last_emit
            .map_or_else(Instant::now, |last| last + FRAME);
        if due <= Instant::now() {
            self.emit();
            return None;
        }
        deadline.or(Some(due))
    }

    fn emit(&mut self) {
        let (Some(change), Some(live)) = (self.pending.take(), &self.live) else {
            return;
        };
        self.last_emit = Some(Instant::now());
        self.context.following.update(live.turn());
        let event = Event::Turn {
            conversation: self.conversation.to_string(),
            turn: live.turn().clone(),
            change,
        };
        self.context.events.as_ref()(event);
    }

    async fn finish(mut self, turn: &str) -> Result<()> {
        if !self.final_snapshot {
            let snapshot: Value = self.context.http.get(&format!("/api/turns/{turn}")).await?;
            self.live = Some(LiveTurn::from_json(&snapshot)?);
            self.snapshot = Some(snapshot);
            self.pending.add(TurnChange::Replaced);
        }
        self.emit();
        let live = self
            .live
            .as_ref()
            .ok_or_else(|| Error::Protocol("the turn ended without any state".into()))?;
        if let Some(snapshot) = &self.snapshot {
            self.context
                .store
                .save_turns(std::slice::from_ref(snapshot))?;
        }
        let change = TurnChange::Finished(live.turn().status.clone());
        self.context.events.as_ref()(Event::Turn {
            conversation: self.conversation.to_string(),
            turn: live.turn().clone(),
            change,
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_events_cut_at_any_byte() {
        let stream =
            "id: e.1\ndata: {\"a\":\"é\"}\n\n: ping\n\nid: e.2\r\ndata: one\r\ndata: two\r\n\r\n";
        for cut in 1..stream.len() {
            let mut parser = SseParser::default();
            let mut events = parser.feed(&stream.as_bytes()[..cut]);
            events.extend(parser.feed(&stream.as_bytes()[cut..]));
            assert_eq!(
                events,
                vec![
                    SseEvent {
                        id: Some("e.1".into()),
                        data: "{\"a\":\"é\"}".into()
                    },
                    SseEvent {
                        id: Some("e.2".into()),
                        data: "one\ntwo".into()
                    },
                ]
            );
        }
    }
}
