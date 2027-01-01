//! What the server tells about people, projects, conversations and turns, in the shape the apps use.
//!
//! **Two paths, keep the higher revision.** A turn, a page of turns, the turn index and notifications can reach an app
//! both as the value an async call returns and in an [`crate::Event`], in either order. Each carries a
//! [`Revision`]: never let a value replace one whose revision is higher (`new.revision.is_newer_than(current.revision)`
//! decides). Reads give a running turn's live version, so a load is never behind the live events.
use std::sync::Arc;

use crate::config::{Capability, Platform};
use crate::markdown::Block;
use crate::revision::Revision;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct User {
    pub id: String,
    pub username: String,
    pub display_name: String,
    pub role: Role,
    pub timezone: String,
    /// Signed in with a temporary password: only [`crate::Client::change_password`] works until it is changed.
    pub must_change_password: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Admin,
    Member,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Meta {
    pub needs_setup: bool,
    pub user: Option<User>,
    pub accounts: Vec<Account>,
    pub site_name: Option<String>,
    /// The House (`<server>/house/`) is available.
    pub house: bool,
    pub unread_notifications: u32,
}

/// An agent account the person may run turns on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Account {
    pub id: String,
    pub provider: String,
    pub label: String,
    pub model: Option<String>,
    pub models: Vec<Model>,
}

/// A model an account offers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Model {
    pub id: String,
    pub name: String,
    pub description: String,
    /// The account's default: [`AccountChoice::model`] can stay `None` for it.
    pub is_default: bool,
    pub efforts: Vec<Effort>,
}

/// A reasoning effort a model offers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Effort {
    pub id: String,
    pub name: String,
}

/// An account to answer a message, with the model and effort picked for it (`None`: the account's default).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccountChoice {
    pub account: String,
    pub model: Option<String>,
    pub effort: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Project {
    pub id: String,
    pub name: String,
    pub description: String,
    pub color: String,
    /// Milliseconds since 1970.
    pub updated_at: i64,
    pub conversation_count: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Conversation {
    pub id: String,
    pub project_id: String,
    pub title: String,
    pub created_at: i64,
    pub updated_at: i64,
    pub turn_count: Option<u32>,
    pub last_prompt: Option<String>,
}

/// Turns of a conversation in order, oldest first.
#[derive(Clone, Debug, Default)]
pub struct TurnPage {
    pub turns: Vec<Arc<Turn>>,
    /// Older turns exist: [`crate::Client::earlier_turns`] with the first turn's id.
    pub has_more: bool,
    /// The page that `open_conversation` returns and the `Newest` page of an event may arrive in either order: an
    /// app shows the one with the higher revision and drops the other.
    pub revision: Revision,
}

/// Every turn of a conversation, oldest first, without content ([`crate::Client::turn_index`]).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TurnIndex {
    pub turns: Vec<TurnSummary>,
    /// A slower, older reading never replaces a newer one: keep the higher revision.
    pub revision: Revision,
}

/// A turn in the index of a conversation: enough to place it before it is loaded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TurnSummary {
    pub id: String,
    pub created_at: i64,
    /// Bytes of the prompt and the answers' text, a hint for the row's height.
    pub weight: u32,
    pub status: Status,
}

/// One message of the person and the answers to it.
#[derive(Clone, Debug)]
pub struct Turn {
    pub id: String,
    pub conversation_id: String,
    pub prompt: Arc<str>,
    pub status: Status,
    pub created_at: i64,
    pub attachments: Vec<Attachment>,
    /// Workspace files the turn created or changed.
    pub files: Vec<GeneratedFile>,
    pub responses: Vec<Response>,
    /// This version of the turn: keep the one with the higher revision, whether it came in a page, from
    /// [`crate::Client::turns`] or in an [`crate::Event::Turn`].
    pub revision: Revision,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GeneratedFile {
    /// Relative to the project's workspace.
    pub path: String,
    /// Bytes, when the server said.
    pub size: Option<u64>,
}

/// State of a turn or a response.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Status {
    Queued,
    Running,
    Done,
    Error,
    Cancelled,
    /// The server stopped while it ran; it can be continued.
    Interrupted,
    Other(String),
}

impl Status {
    pub fn is_finished(&self) -> bool {
        !matches!(self, Status::Queued | Status::Running)
    }
}

#[derive(Clone, Debug)]
pub struct Response {
    pub id: String,
    /// `answer`, or `verdict` for an evaluator.
    pub kind: String,
    pub account_id: String,
    pub provider: String,
    pub label: String,
    pub model: Option<String>,
    pub status: Status,
    pub parts: Vec<Part>,
    pub error: Option<String>,
    pub started_at: Option<i64>,
    pub finished_at: Option<i64>,
}

#[derive(Clone, Debug)]
pub enum Part {
    Text {
        id: String,
        text: Arc<str>,
        blocks: Arc<[Arc<Block>]>,
    },
    Thinking {
        id: String,
        text: Arc<str>,
    },
    Tool(ToolPart),
    /// A part this client does not know; `summary` is something short to show.
    Other {
        id: String,
        kind: String,
        summary: String,
    },
}

impl Part {
    pub fn id(&self) -> &str {
        match self {
            Part::Text { id, .. } | Part::Thinking { id, .. } | Part::Other { id, .. } => id,
            Part::Tool(tool) => &tool.id,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolPart {
    pub id: String,
    pub name: String,
    /// A short description of what the tool was asked.
    pub input: String,
    pub output: String,
    pub status: Status,
    /// The full output is longer than `output`: [`crate::Client::full_part`] fetches it.
    pub truncated: bool,
    /// Characters (UTF-16 units, as the server counts) of the full output.
    pub output_length: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attachment {
    pub id: String,
    pub name: String,
    pub size: u64,
    pub conversation_id: String,
    pub turn_id: Option<String>,
    /// Server path of the file, for [`crate::Client::download_url`].
    pub url: String,
    /// Server path of a picture of it, for [`crate::Client::image`].
    pub preview_url: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notification {
    pub id: String,
    pub kind: String,
    pub title: String,
    pub body: String,
    pub project_id: Option<String>,
    pub conversation_id: Option<String>,
    pub turn_id: Option<String>,
    pub status: NotificationStatus,
    pub created_at: i64,
    /// Keep the version with the higher revision, whether it came in a list or in an [`crate::Event::Notification`].
    pub revision: Revision,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum NotificationStatus {
    Unread,
    Read,
    /// A question that was answered with the next message.
    Answered,
    Dismissed,
    Other(String),
}

impl NotificationStatus {
    pub fn is_unread(&self) -> bool {
        *self == NotificationStatus::Unread
    }

    pub(crate) fn parse(text: &str) -> Self {
        match text {
            "unread" => NotificationStatus::Unread,
            "read" => NotificationStatus::Read,
            "answered" => NotificationStatus::Answered,
            "dismissed" => NotificationStatus::Dismissed,
            other => NotificationStatus::Other(other.to_string()),
        }
    }

    pub(crate) fn as_str(&self) -> &str {
        match self {
            NotificationStatus::Unread => "unread",
            NotificationStatus::Read => "read",
            NotificationStatus::Answered => "answered",
            NotificationStatus::Dismissed => "dismissed",
            NotificationStatus::Other(other) => other,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotificationFilter {
    Unread,
    All,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotificationList {
    pub items: Vec<Notification>,
    pub unread: u32,
    pub revision: Revision,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchHit {
    pub conversation_id: String,
    pub title: String,
    pub project_id: String,
    pub project_name: String,
    pub color: String,
    pub updated_at: i64,
}

/// One of the person's devices, as the server lists them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Device {
    pub id: String,
    pub name: String,
    pub platform: Platform,
    pub caps: Vec<Capability>,
    pub online: bool,
    pub allow_control: bool,
    pub allow_agents: bool,
    pub last_seen: Option<i64>,
}

/// A file saved by [`crate::Client::download`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Download {
    pub bytes: u64,
    /// The name the server suggested (`Content-Disposition`), if any.
    pub filename: Option<String>,
}

/// A decoded picture, scaled to fit the requested size. Premultiplied alpha, rows packed (stride = width * 4).
#[derive(Clone, PartialEq, Eq)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub format: PixelFormat,
    pub pixels: Vec<u8>,
}

impl std::fmt::Debug for Image {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Image({}x{} {:?})", self.width, self.height, self.format)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PixelFormat {
    Rgba,
    Bgra,
}
