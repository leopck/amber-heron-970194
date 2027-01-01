//! Turns as the server sends them (JSON, possibly with malformed parts) turned into [`Turn`]s, and live turn events
//! applied to them the way the web's `applyEvent` does. Text parts are Markdown [`Document`]s that grow with each
//! delta instead of being parsed again.
use std::sync::Arc;

use serde_json::{Map, Value};

use crate::api::{Attachment, GeneratedFile, Part, Response, Status, ToolPart, Turn};
use crate::error::{Error, Result};
use crate::event::{PartRef, TurnChange};
use crate::markdown::Document;
use crate::revision::{self, Revision};

pub(crate) fn str_field(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).map(str::to_string)
}

fn string(value: &Value, key: &str) -> String {
    str_field(value, key).unwrap_or_default()
}

fn int(value: &Value, key: &str) -> Option<i64> {
    value.get(key).and_then(Value::as_i64)
}

pub(crate) fn status(text: &str) -> Status {
    match text {
        "queued" => Status::Queued,
        "running" => Status::Running,
        "done" => Status::Done,
        "error" => Status::Error,
        "cancelled" => Status::Cancelled,
        "interrupted" => Status::Interrupted,
        other => Status::Other(other.to_string()),
    }
}

fn status_field(value: &Value, key: &str) -> Status {
    status(value.get(key).and_then(Value::as_str).unwrap_or("queued"))
}

pub(crate) fn attachment(value: &Value) -> Attachment {
    Attachment {
        id: string(value, "id"),
        name: string(value, "name"),
        size: value.get("size").and_then(Value::as_u64).unwrap_or(0),
        conversation_id: string(value, "conversationId"),
        turn_id: str_field(value, "turnId"),
        url: string(value, "url"),
        preview_url: str_field(value, "previewUrl"),
    }
}

/// A file entry: a path string or an object with a `path` and `size`.
fn generated_file(value: &Value) -> Option<GeneratedFile> {
    let path = value
        .as_str()
        .map(str::to_string)
        .or_else(|| str_field(value, "path"))?;
    Some(GeneratedFile {
        path,
        size: value.get("size").and_then(Value::as_u64),
    })
}

/// What a part holds besides its other fields.
#[derive(Clone, Debug)]
enum Content {
    Markdown(Document),
    Plain(String),
    Nothing,
}

#[derive(Clone, Debug)]
struct LivePart {
    /// Every field the server sent except `text`.
    fields: Map<String, Value>,
    content: Content,
}

impl LivePart {
    fn new(value: &Value, index: usize) -> Self {
        let mut fields = value.as_object().cloned().unwrap_or_default();
        let text = match fields.remove("text") {
            Some(Value::String(text)) => text,
            _ => String::new(),
        };
        if !fields.get("id").is_some_and(Value::is_string) {
            fields.insert("id".into(), Value::String(format!("part-{index}")));
        }
        let content = match fields.get("type").and_then(Value::as_str) {
            Some("text") => Content::Markdown(Document::parse(&text)),
            Some("reasoning" | "thinking") => Content::Plain(text),
            _ => Content::Nothing,
        };
        Self { fields, content }
    }

    fn id(&self) -> &str {
        self.fields
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or_default()
    }

    /// Fields of a `part` event override, except empty ones (as on the server).
    fn merge(&mut self, update: &Map<String, Value>) {
        for (key, value) in update {
            let empty = value.is_null() || value.as_str() == Some("");
            if empty {
                continue;
            }
            if key == "text" {
                if let Value::String(text) = value {
                    self.replace_text(text);
                }
            } else {
                self.fields.insert(key.clone(), value.clone());
            }
        }
    }

    fn replace_text(&mut self, text: &str) {
        match &mut self.content {
            Content::Markdown(doc) if text.starts_with(doc.text()) => {
                let grown = &text[doc.text().len()..];
                doc.push(grown);
            }
            Content::Markdown(doc) => *doc = Document::parse(text),
            Content::Plain(plain) => *plain = text.to_string(),
            Content::Nothing => {}
        }
    }

    fn append(&mut self, delta: &str) {
        match &mut self.content {
            Content::Markdown(doc) => doc.push(delta),
            Content::Plain(plain) => plain.push_str(delta),
            Content::Nothing => {}
        }
    }

    fn part(&self) -> Part {
        let id = self.id().to_string();
        let kind = self
            .fields
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        let value = Value::Object(self.fields.clone());
        match &self.content {
            Content::Markdown(doc) => Part::Text {
                id,
                text: Arc::from(doc.text()),
                blocks: Arc::from(doc.blocks()),
            },
            Content::Plain(text) => Part::Thinking {
                id,
                text: Arc::from(text.as_str()),
            },
            Content::Nothing if kind == "tool" => {
                let output = text_or_json(value.get("output"));
                let shown_length = output.encode_utf16().count() as u64;
                Part::Tool(ToolPart {
                    id,
                    name: string(&value, "name"),
                    input: text_or_json(value.get("input")),
                    output_length: value
                        .get("outputLength")
                        .and_then(Value::as_u64)
                        .unwrap_or(shown_length),
                    output,
                    status: status_field(&value, "status"),
                    truncated: value
                        .get("outputTruncated")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                })
            }
            Content::Nothing => Part::Other {
                id,
                kind: kind.to_string(),
                summary: str_field(&value, "note")
                    .or_else(|| str_field(&value, "title"))
                    .unwrap_or_else(|| kind.to_string()),
            },
        }
    }
}

fn text_or_json(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(text)) => text.clone(),
        Some(other) => other.to_string(),
    }
}

/// One response with its parts in order.
#[derive(Clone, Debug)]
struct LiveResponse {
    response: Response,
    parts: Vec<LivePart>,
}

impl LiveResponse {
    fn new(value: &Value) -> Self {
        let parts: Vec<LivePart> = value
            .get("parts")
            .and_then(Value::as_array)
            .map(|parts| {
                parts
                    .iter()
                    .enumerate()
                    .filter(|(_, p)| p.is_object())
                    .map(|(i, p)| LivePart::new(p, i))
                    .collect()
            })
            .unwrap_or_default();
        let response = Response {
            id: string(value, "id"),
            kind: str_field(value, "kind").unwrap_or_else(|| "answer".into()),
            account_id: string(value, "accountId"),
            provider: string(value, "provider"),
            label: string(value, "label"),
            model: str_field(value, "model"),
            status: status_field(value, "status"),
            parts: parts.iter().map(LivePart::part).collect(),
            error: str_field(value, "error"),
            started_at: int(value, "startedAt"),
            finished_at: int(value, "finishedAt"),
        };
        Self { response, parts }
    }
}

/// A turn that can take live events.
#[derive(Clone, Debug)]
pub(crate) struct LiveTurn {
    turn: Arc<Turn>,
    responses: Vec<LiveResponse>,
}

impl LiveTurn {
    pub(crate) fn from_json(value: &Value) -> Result<Self> {
        let id =
            str_field(value, "id").ok_or_else(|| Error::Protocol("a turn without an id".into()))?;
        let responses: Vec<LiveResponse> = value
            .get("responses")
            .and_then(Value::as_array)
            .map(|r| r.iter().map(LiveResponse::new).collect())
            .unwrap_or_default();
        let list = |key: &str| {
            value
                .get(key)
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default()
        };
        let turn = Turn {
            id,
            conversation_id: string(value, "conversation_id"),
            prompt: Arc::from(
                value
                    .get("prompt")
                    .and_then(Value::as_str)
                    .unwrap_or_default(),
            ),
            status: status_field(value, "status"),
            created_at: int(value, "created_at").unwrap_or(0),
            attachments: list("attachments").iter().map(attachment).collect(),
            files: list("files").iter().filter_map(generated_file).collect(),
            responses: responses.iter().map(|r| r.response.clone()).collect(),
            revision: revision::next(),
        };
        Ok(Self {
            turn: Arc::new(turn),
            responses,
        })
    }

    pub(crate) fn turn(&self) -> &Arc<Turn> {
        &self.turn
    }

    /// Applies one event of `/api/turns/:id/stream`. Returns what changed, or `None` for events without effect.
    /// A changed turn gets a new revision.
    pub(crate) fn apply(&mut self, event: &Value) -> Result<Option<TurnChange>> {
        let change = self.apply_event(event)?;
        if change.is_some() {
            Arc::make_mut(&mut self.turn).revision = revision::next();
        }
        Ok(change)
    }

    fn apply_event(&mut self, event: &Value) -> Result<Option<TurnChange>> {
        match event.get("type").and_then(Value::as_str) {
            Some("snapshot") => {
                let turn = event
                    .get("turn")
                    .ok_or_else(|| Error::Protocol("a snapshot without a turn".into()))?;
                *self = Self::from_json(turn)?;
                Ok(Some(TurnChange::Replaced))
            }
            Some("turn_done") => {
                let status = status_field(event, "status");
                let turn = Arc::make_mut(&mut self.turn);
                turn.status = status.clone();
                if let Some(files) = event.get("files").and_then(Value::as_array) {
                    turn.files = files.iter().filter_map(generated_file).collect();
                }
                Ok(Some(TurnChange::Finished(status)))
            }
            Some(kind) => Ok(self.apply_to_response(kind, event)),
            None => Ok(None),
        }
    }

    fn apply_to_response(&mut self, kind: &str, event: &Value) -> Option<TurnChange> {
        let response_id = event.get("responseId").and_then(Value::as_str)?;
        let index = self
            .responses
            .iter()
            .position(|r| r.response.id == response_id)?;
        let live = &mut self.responses[index];
        let changed_part = match kind {
            "status" => {
                update_status(&mut live.response, event);
                None
            }
            "session" => {
                live.response.model = str_field(event, "model").or(live.response.model.take());
                None
            }
            "route" => {
                reroute(live, event);
                None
            }
            "part" => Some(merge_part(live, event.get("part")?.as_object()?)),
            "delta" => {
                let part_id = event.get("id").and_then(Value::as_str)?;
                let text = event.get("text").and_then(Value::as_str)?;
                let part = live.parts.iter_mut().position(|p| p.id() == part_id)?;
                live.parts[part].append(text);
                Some(part)
            }
            _ => return None,
        };
        if let Some(part) = changed_part {
            live.response.parts[part] = live.parts[part].part();
        }
        let refs = changed_part
            .map(|part| {
                vec![PartRef {
                    response: response_id.to_string(),
                    part: live.parts[part].id().to_string(),
                }]
            })
            .unwrap_or_default();
        Arc::make_mut(&mut self.turn).responses[index] = self.responses[index].response.clone();
        Some(TurnChange::Parts(refs))
    }
}

fn update_status(response: &mut Response, event: &Value) {
    if let Some(text) = event.get("status").and_then(Value::as_str) {
        response.status = status(text);
    }
    response.error = str_field(event, "error").or(response.error.take());
    response.started_at = int(event, "startedAt").or(response.started_at);
    response.finished_at = int(event, "finishedAt").or(response.finished_at);
}

/// Auto routing moved the answer to another account: it starts again.
fn reroute(live: &mut LiveResponse, event: &Value) {
    let response = &mut live.response;
    response.account_id =
        str_field(event, "accountId").unwrap_or(std::mem::take(&mut response.account_id));
    response.provider =
        str_field(event, "provider").unwrap_or(std::mem::take(&mut response.provider));
    response.label = str_field(event, "label").unwrap_or(std::mem::take(&mut response.label));
    response.model = str_field(event, "model");
    response.status = Status::Queued;
    response.error = None;
    response.parts.clear();
    live.parts.clear();
}

/// Returns the index of the part that changed.
fn merge_part(live: &mut LiveResponse, update: &Map<String, Value>) -> usize {
    let id = update.get("id").and_then(Value::as_str);
    match id.and_then(|id| live.parts.iter().position(|p| p.id() == id)) {
        Some(index) => {
            live.parts[index].merge(update);
            index
        }
        None => {
            let part = LivePart::new(&Value::Object(update.clone()), live.parts.len());
            live.response.parts.push(part.part());
            live.parts.push(part);
            live.parts.len() - 1
        }
    }
}

/// One part on its own (the full part behind a preview).
pub(crate) fn part(value: &Value) -> Part {
    LivePart::new(value, 0).part()
}

/// Parses each turn of a page, all at `revision` (taken when the reading began); one broken turn is skipped rather
/// than losing the page.
pub(crate) fn turns_from_json(values: &[Value], revision: Revision) -> Vec<Arc<Turn>> {
    values
        .iter()
        .filter_map(|v| LiveTurn::from_json(v).ok())
        .map(|live| {
            let mut turn = live.turn;
            Arc::make_mut(&mut turn).revision = revision;
            turn
        })
        .collect()
}

/// Groups changed parts of several events into one change.
#[derive(Default)]
pub(crate) struct PendingChange {
    replaced: bool,
    parts: Vec<PartRef>,
    any: bool,
}

impl PendingChange {
    pub(crate) fn add(&mut self, change: TurnChange) {
        self.any = true;
        match change {
            TurnChange::Replaced => self.replaced = true,
            TurnChange::Parts(parts) => {
                for part in parts {
                    if !self.parts.contains(&part) {
                        self.parts.push(part);
                    }
                }
            }
            TurnChange::Finished(_) => {}
        }
    }

    pub(crate) fn take(&mut self) -> Option<TurnChange> {
        let taken = std::mem::take(self);
        if !taken.any {
            return None;
        }
        Some(if taken.replaced {
            TurnChange::Replaced
        } else {
            TurnChange::Parts(taken.parts)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn turn_json() -> Value {
        json!({
            "id": "t1", "conversation_id": "c1", "prompt": "hi", "status": "running", "created_at": 5,
            "attachments": [], "files": [],
            "responses": [{ "id": "r1", "accountId": "a", "provider": "claude", "label": "Claude", "status": "running",
                "parts": [{ "id": "p1", "type": "text", "text": "Hello" }, { "type": "text", "text": { "bad": 1 } }] }]
        })
    }

    fn text_of(turn: &Turn) -> String {
        match &turn.responses[0].parts[0] {
            Part::Text { text, .. } => text.to_string(),
            other => panic!("not text: {other:?}"),
        }
    }

    #[test]
    fn applies_deltas_parts_and_the_end_like_the_web() {
        let mut live = LiveTurn::from_json(&turn_json()).unwrap();
        assert_eq!(
            live.turn().responses[0].parts.len(),
            2,
            "a malformed part is kept as an empty text part"
        );
        let change = live
            .apply(&json!({"type": "delta", "responseId": "r1", "id": "p1", "text": " world"}))
            .unwrap();
        assert_eq!(
            change,
            Some(TurnChange::Parts(vec![PartRef {
                response: "r1".into(),
                part: "p1".into()
            }]))
        );
        assert_eq!(text_of(live.turn()), "Hello world");

        live.apply(&json!({"type": "part", "responseId": "r1", "part": {"id": "tool1", "type": "tool", "name": "Bash", "input": "ls", "status": "running"}})).unwrap();
        live.apply(&json!({"type": "part", "responseId": "r1", "part": {"id": "tool1", "output": "a b", "status": "done", "name": ""}})).unwrap();
        let Part::Tool(tool) = &live.turn().responses[0].parts[2] else {
            panic!()
        };
        assert_eq!(
            (tool.name.as_str(), tool.output.as_str(), &tool.status),
            ("Bash", "a b", &Status::Done)
        );

        assert_eq!(
            live.apply(&json!({"type": "delta", "responseId": "nope", "id": "p1", "text": "x"}))
                .unwrap(),
            None
        );
        let done = live
            .apply(&json!({"type": "turn_done", "status": "done"}))
            .unwrap();
        assert_eq!(done, Some(TurnChange::Finished(Status::Done)));
        assert_eq!(live.turn().status, Status::Done);
    }

    #[test]
    fn a_route_event_starts_the_answer_again() {
        let mut live = LiveTurn::from_json(&turn_json()).unwrap();
        live.apply(
            &json!({"type": "route", "responseId": "r1", "accountId": "b", "label": "Other"}),
        )
        .unwrap();
        let response = &live.turn().responses[0];
        assert_eq!(
            (
                response.account_id.as_str(),
                response.parts.len(),
                &response.status
            ),
            ("b", 0, &Status::Queued)
        );
    }
}
