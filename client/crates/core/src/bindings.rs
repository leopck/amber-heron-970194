//! UniFFI bindings for the iPhone (Swift) and Android (Kotlin) apps: the same operations as [`Client`] with
//! callbacks. Names carry a prefix (`Hub…`, `Md…`, `CoreError`) so they do not clash with SwiftUI or Kotlin.
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use url::Url;

use crate::api::{self, PixelFormat, Status, Turn};
use crate::config::{Capability, ClientConfig, DeviceInfo, Platform, PushRegistration, PushTarget};
use crate::device::{DeviceLink, RemoteScreen};
use crate::error::Error;
use crate::event::{
    AssistEvent, ConnectionState, ConversationChange, Event, SessionEvent, TurnChange,
};
use crate::host::{
    Action, Call, CallAnswer, CancelToken, DeviceHost, Element, FrameSink, InputEvent, Mark,
    MouseButton, Picture, ScreenAnswer, ScreenSize, SessionInfo, SessionKind, Target,
};
use crate::markdown::{self, Block};
use crate::screen::{self, Frame};
use crate::secret::SecretStore;
use crate::sync::lock;
use crate::{Client, Result};

// ------------------------------------------------------------------------------------------------ errors

/// Every variant carries its plain text in `reason` (Kotlin's `message` is taken: uniffi builds it as
/// "reason=…"). Not a flat error: a phone's `HubDeviceHost` throws these back into core, and uniffi cannot lift
/// flat errors.
#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum CoreError {
    #[error("{reason}")]
    SignedOut { reason: String },
    /// The URL to open comes with `HubConnectionState.NeedsAccessLogin`.
    #[error("{reason}")]
    NeedsAccessLogin { reason: String },
    /// Show the app key field: Cloudflare's browser check stops the app (see `HubClient.set_app_key`).
    #[error("{reason}")]
    CloudflareChallenge { reason: String, app_key_sent: bool },
    /// The server did not answer in time; for a message, the server was asked first whether it arrived.
    #[error("{reason}")]
    TimedOut { reason: String },
    /// No connection to the server (no network, refused, cut off): the server gave no answer at all.
    #[error("{reason}")]
    Unreachable { reason: String },
    #[error("{reason}")]
    Failed { reason: String },
}

impl From<Error> for CoreError {
    fn from(error: Error) -> Self {
        let reason = error.to_string();
        match error {
            Error::SignedOut => CoreError::SignedOut { reason },
            Error::NeedsAccessLogin(_) => CoreError::NeedsAccessLogin { reason },
            Error::CloudflareChallenge { app_key_sent } => CoreError::CloudflareChallenge {
                reason,
                app_key_sent,
            },
            Error::TimedOut => CoreError::TimedOut { reason },
            Error::Network(_) => CoreError::Unreachable { reason },
            _ => CoreError::Failed { reason },
        }
    }
}

impl From<CoreError> for Error {
    fn from(error: CoreError) -> Self {
        Error::Device(error.to_string())
    }
}

/// A foreign exception that is not a `CoreError` becomes one instead of a panic.
impl From<uniffi::UnexpectedUniFFICallbackError> for CoreError {
    fn from(error: uniffi::UnexpectedUniFFICallbackError) -> Self {
        CoreError::Failed {
            reason: error.reason,
        }
    }
}

type FfiResult<T> = std::result::Result<T, CoreError>;

// ------------------------------------------------------------------------------------------------ callbacks

#[uniffi::export(with_foreign)]
pub trait HubEventListener: Send + Sync {
    fn on_event(&self, event: HubEvent);
}

/// The Keychain or Android Keystore.
#[uniffi::export(with_foreign)]
pub trait HubSecretStore: Send + Sync {
    fn get(&self, key: String) -> FfiResult<Option<String>>;
    fn set(&self, key: String, value: String) -> FfiResult<()>;
    fn delete(&self, key: String) -> FfiResult<()>;
}

struct ForeignSecrets(Arc<dyn HubSecretStore>);

impl SecretStore for ForeignSecrets {
    fn get(&self, key: &str) -> Result<Option<String>> {
        Ok(self.0.get(key.to_string())?)
    }

    fn set(&self, key: &str, value: &str) -> Result<()> {
        Ok(self.0.set(key.to_string(), value.to_string())?)
    }

    fn delete(&self, key: &str) -> Result<()> {
        Ok(self.0.delete(key.to_string())?)
    }
}

#[uniffi::export(with_foreign)]
pub trait HubProgress: Send + Sync {
    fn on_progress(&self, sent_bytes: u64);
}

/// What answers viewers and agents on a phone.
#[uniffi::export(with_foreign)]
pub trait HubDeviceHost: Send + Sync {
    fn screen(&self) -> FfiResult<HubScreenSize>;
    fn start_capture(&self, sink: Arc<HubFrameSink>) -> FfiResult<()>;
    fn stop_capture(&self);
    fn input(&self, events: Vec<HubInputEvent>) -> FfiResult<()>;
    /// Blocking, on a worker thread.
    fn call(&self, call: HubCall, cancel: Arc<HubCancelToken>) -> FfiResult<HubCallAnswer>;
    fn session_changed(&self, sessions: Vec<HubSessionInfo>);
}

struct ForeignHost(Arc<dyn HubDeviceHost>);

impl DeviceHost for ForeignHost {
    fn screen(&self) -> Result<ScreenSize> {
        Ok(self.0.screen()?.into())
    }

    fn start_capture(&self, sink: FrameSink) -> Result<()> {
        Ok(self.0.start_capture(Arc::new(HubFrameSink { sink }))?)
    }

    fn stop_capture(&self) {
        self.0.stop_capture();
    }

    fn input(&self, events: &[InputEvent]) -> Result<()> {
        Ok(self
            .0
            .input(events.iter().cloned().map(HubInputEvent::from).collect())?)
    }

    fn call(&self, call: Call, cancel: CancelToken) -> Result<CallAnswer> {
        Ok(self
            .0
            .call(call.into(), Arc::new(HubCancelToken { token: cancel }))?
            .into())
    }

    fn session_changed(&self, sessions: &[SessionInfo]) {
        self.0
            .session_changed(sessions.iter().cloned().map(HubSessionInfo::from).collect());
    }
}

#[derive(uniffi::Object)]
pub struct HubFrameSink {
    sink: FrameSink,
}

#[uniffi::export]
impl HubFrameSink {
    /// One captured frame in BGRA; `stride` is the bytes from one row to the next.
    pub fn push(&self, width: u32, height: u32, stride: u32, bgra: Vec<u8>) {
        self.sink.push(&Frame {
            width,
            height,
            stride: stride as usize,
            bgra: &bgra,
            dirty: None,
        });
    }
}

#[derive(uniffi::Object)]
pub struct HubCancelToken {
    token: CancelToken,
}

#[uniffi::export]
impl HubCancelToken {
    pub fn is_cancelled(&self) -> bool {
        self.token.is_cancelled()
    }

    /// Blocks until cancelled or `timeout_ms` passed; returns whether it was cancelled.
    pub fn wait_timeout(&self, timeout_ms: u64) -> bool {
        self.token.wait_timeout(Duration::from_millis(timeout_ms))
    }
}

// ------------------------------------------------------------------------------------------------ configuration

#[derive(uniffi::Enum)]
pub enum HubPlatform {
    Mac,
    Windows,
    Ios,
    Android,
}

#[derive(uniffi::Record)]
pub struct HubDeviceInfo {
    pub id: String,
    pub name: String,
    pub platform: HubPlatform,
    pub screen: bool,
    pub input: bool,
    pub elements: bool,
    pub allow_control: bool,
    pub allow_agents: bool,
    pub push: HubPush,
}

#[derive(uniffi::Enum)]
pub enum HubPush {
    /// Leave the stored registration as it is.
    Keep,
    Apns {
        token: String,
        sandbox: bool,
    },
    /// Delete the stored registration.
    Clear,
}

impl From<HubPush> for PushRegistration {
    fn from(push: HubPush) -> Self {
        match push {
            HubPush::Keep => PushRegistration::Keep,
            HubPush::Apns { token, sandbox } => {
                PushRegistration::Set(PushTarget::Apns { token, sandbox })
            }
            HubPush::Clear => PushRegistration::Clear,
        }
    }
}

impl From<HubDeviceInfo> for DeviceInfo {
    fn from(info: HubDeviceInfo) -> Self {
        let caps = [
            (info.screen, Capability::Screen),
            (info.input, Capability::Input),
            (info.elements, Capability::Elements),
        ];
        DeviceInfo {
            id: info.id,
            name: info.name,
            platform: match info.platform {
                HubPlatform::Mac => Platform::Mac,
                HubPlatform::Windows => Platform::Windows,
                HubPlatform::Ios => Platform::Ios,
                HubPlatform::Android => Platform::Android,
            },
            caps: caps
                .into_iter()
                .filter(|(on, _)| *on)
                .map(|(_, cap)| cap)
                .collect(),
            allow_control: info.allow_control,
            allow_agents: info.allow_agents,
            push: info.push.into(),
        }
    }
}

fn parse_url(server: &str) -> FfiResult<Url> {
    Url::parse(server).map_err(|e| CoreError::Failed {
        reason: format!("not a server address: {e}"),
    })
}

// ------------------------------------------------------------------------------------------------ data

#[derive(uniffi::Record)]
pub struct HubUser {
    pub id: String,
    pub username: String,
    pub display_name: String,
    pub admin: bool,
    pub timezone: String,
    pub must_change_password: bool,
}

impl From<api::User> for HubUser {
    fn from(u: api::User) -> Self {
        HubUser {
            id: u.id,
            username: u.username,
            display_name: u.display_name,
            admin: u.role == api::Role::Admin,
            timezone: u.timezone,
            must_change_password: u.must_change_password,
        }
    }
}

#[derive(uniffi::Record)]
pub struct HubEffort {
    pub id: String,
    pub name: String,
}

#[derive(uniffi::Record)]
pub struct HubModel {
    pub id: String,
    pub name: String,
    pub description: String,
    pub is_default: bool,
    pub efforts: Vec<HubEffort>,
}

#[derive(uniffi::Record)]
pub struct HubAccount {
    pub id: String,
    pub provider: String,
    pub label: String,
    pub model: Option<String>,
    pub models: Vec<HubModel>,
}

impl From<api::Account> for HubAccount {
    fn from(a: api::Account) -> Self {
        let models = a
            .models
            .into_iter()
            .map(|m| HubModel {
                id: m.id,
                name: m.name,
                description: m.description,
                is_default: m.is_default,
                efforts: m
                    .efforts
                    .into_iter()
                    .map(|e| HubEffort {
                        id: e.id,
                        name: e.name,
                    })
                    .collect(),
            })
            .collect();
        HubAccount {
            id: a.id,
            provider: a.provider,
            label: a.label,
            model: a.model,
            models,
        }
    }
}

/// An account to answer, with its model and effort (`None`: the account's default).
#[derive(uniffi::Record)]
pub struct HubAccountChoice {
    pub account: String,
    pub model: Option<String>,
    pub effort: Option<String>,
}

fn choices(accounts: Vec<HubAccountChoice>) -> Vec<api::AccountChoice> {
    accounts
        .into_iter()
        .map(|a| api::AccountChoice {
            account: a.account,
            model: a.model,
            effort: a.effort,
        })
        .collect()
}

#[derive(uniffi::Record)]
pub struct HubGeneratedFile {
    pub path: String,
    pub size: Option<u64>,
}

#[derive(uniffi::Record)]
pub struct HubMeta {
    pub needs_setup: bool,
    pub user: Option<HubUser>,
    pub accounts: Vec<HubAccount>,
    pub site_name: Option<String>,
    pub house: bool,
    pub unread_notifications: u32,
}

impl From<api::Meta> for HubMeta {
    fn from(m: api::Meta) -> Self {
        HubMeta {
            needs_setup: m.needs_setup,
            user: m.user.map(Into::into),
            accounts: m.accounts.into_iter().map(Into::into).collect(),
            site_name: m.site_name,
            house: m.house,
            unread_notifications: m.unread_notifications,
        }
    }
}

#[derive(uniffi::Record)]
pub struct HubProject {
    pub id: String,
    pub name: String,
    pub description: String,
    pub color: String,
    pub updated_at: i64,
    pub conversation_count: u32,
}

impl From<api::Project> for HubProject {
    fn from(p: api::Project) -> Self {
        HubProject {
            id: p.id,
            name: p.name,
            description: p.description,
            color: p.color,
            updated_at: p.updated_at,
            conversation_count: p.conversation_count,
        }
    }
}

#[derive(uniffi::Record)]
pub struct HubConversation {
    pub id: String,
    pub project_id: String,
    pub title: String,
    pub created_at: i64,
    pub updated_at: i64,
    pub turn_count: Option<u32>,
    pub last_prompt: Option<String>,
}

impl From<api::Conversation> for HubConversation {
    fn from(c: api::Conversation) -> Self {
        HubConversation {
            id: c.id,
            project_id: c.project_id,
            title: c.title,
            created_at: c.created_at,
            updated_at: c.updated_at,
            turn_count: c.turn_count,
            last_prompt: c.last_prompt,
        }
    }
}

#[derive(uniffi::Enum, Clone)]
pub enum HubStatus {
    Queued,
    Running,
    Done,
    Error,
    Cancelled,
    Interrupted,
    Other { name: String },
}

impl From<Status> for HubStatus {
    fn from(s: Status) -> Self {
        match s {
            Status::Queued => HubStatus::Queued,
            Status::Running => HubStatus::Running,
            Status::Done => HubStatus::Done,
            Status::Error => HubStatus::Error,
            Status::Cancelled => HubStatus::Cancelled,
            Status::Interrupted => HubStatus::Interrupted,
            Status::Other(name) => HubStatus::Other { name },
        }
    }
}

#[derive(uniffi::Record)]
pub struct HubAttachment {
    pub id: String,
    pub name: String,
    pub size: u64,
    pub url: String,
    pub preview_url: Option<String>,
}

impl From<api::Attachment> for HubAttachment {
    fn from(a: api::Attachment) -> Self {
        HubAttachment {
            id: a.id,
            name: a.name,
            size: a.size,
            url: a.url,
            preview_url: a.preview_url,
        }
    }
}

#[derive(uniffi::Enum)]
pub enum HubPartKind {
    /// Markdown: its rows come from `HubClient.blocks`.
    Text,
    Thinking,
    Tool,
    Other,
}

#[derive(uniffi::Record)]
pub struct HubPart {
    pub id: String,
    pub kind: HubPartKind,
    /// Thinking text, a tool's output, or a short summary of another part; empty for Markdown text.
    pub text: String,
    pub tool_name: String,
    pub tool_input: String,
    pub tool_status: Option<HubStatus>,
    /// The tool output is a preview: `HubClient.full_part` has all of it.
    pub truncated: bool,
    /// Characters (UTF-16 units) of the full tool output.
    pub output_length: u64,
    /// Rows of a Markdown part.
    pub block_count: u32,
}

impl From<&api::Part> for HubPart {
    fn from(part: &api::Part) -> Self {
        let base = |kind, text: &str| HubPart {
            id: part.id().to_string(),
            kind,
            text: text.to_string(),
            tool_name: String::new(),
            tool_input: String::new(),
            tool_status: None,
            truncated: false,
            output_length: 0,
            block_count: 0,
        };
        match part {
            api::Part::Text { blocks, .. } => HubPart {
                block_count: blocks.len() as u32,
                ..base(HubPartKind::Text, "")
            },
            api::Part::Thinking { text, .. } => base(HubPartKind::Thinking, text),
            api::Part::Other { summary, .. } => base(HubPartKind::Other, summary),
            api::Part::Tool(tool) => HubPart {
                tool_name: tool.name.clone(),
                tool_input: tool.input.clone(),
                tool_status: Some(tool.status.clone().into()),
                truncated: tool.truncated,
                output_length: tool.output_length,
                ..base(HubPartKind::Tool, &tool.output)
            },
        }
    }
}

#[derive(uniffi::Record)]
pub struct HubResponse {
    pub id: String,
    pub kind: String,
    pub account_id: String,
    pub provider: String,
    pub label: String,
    pub model: Option<String>,
    pub status: HubStatus,
    pub error: Option<String>,
    pub started_at: Option<i64>,
    pub finished_at: Option<i64>,
    pub parts: Vec<HubPart>,
}

#[derive(uniffi::Record)]
pub struct HubTurn {
    pub id: String,
    pub conversation_id: String,
    pub prompt: String,
    pub status: HubStatus,
    pub created_at: i64,
    pub attachments: Vec<HubAttachment>,
    pub files: Vec<HubGeneratedFile>,
    pub responses: Vec<HubResponse>,
    /// Keep the version with the higher revision, whichever way it arrived (a page, `turns`, an event).
    pub revision: u64,
}

impl From<&Turn> for HubTurn {
    fn from(t: &Turn) -> Self {
        HubTurn {
            id: t.id.clone(),
            conversation_id: t.conversation_id.clone(),
            prompt: t.prompt.to_string(),
            status: t.status.clone().into(),
            created_at: t.created_at,
            attachments: t.attachments.iter().cloned().map(Into::into).collect(),
            files: t
                .files
                .iter()
                .map(|f| HubGeneratedFile {
                    path: f.path.clone(),
                    size: f.size,
                })
                .collect(),
            responses: t
                .responses
                .iter()
                .map(|r| HubResponse {
                    id: r.id.clone(),
                    kind: r.kind.clone(),
                    account_id: r.account_id.clone(),
                    provider: r.provider.clone(),
                    label: r.label.clone(),
                    model: r.model.clone(),
                    status: r.status.clone().into(),
                    error: r.error.clone(),
                    started_at: r.started_at,
                    finished_at: r.finished_at,
                    parts: r.parts.iter().map(HubPart::from).collect(),
                })
                .collect(),
            revision: t.revision.value(),
        }
    }
}

#[derive(uniffi::Record)]
pub struct HubTurnSummary {
    pub id: String,
    pub created_at: i64,
    /// Bytes of prompt and answer text: a hint for the row's height.
    pub weight: u32,
    pub status: HubStatus,
}

/// `openConversation` returns a page and a `conversation` event brings one; they may arrive in either order: show
/// the one with the higher revision.
#[derive(uniffi::Record)]
pub struct HubTurnPage {
    pub turns: Vec<HubTurn>,
    pub has_more: bool,
    pub revision: u64,
}

#[derive(uniffi::Record)]
pub struct HubTurnIndex {
    pub turns: Vec<HubTurnSummary>,
    pub revision: u64,
}

#[derive(uniffi::Record)]
pub struct HubNotification {
    pub id: String,
    pub kind: String,
    pub title: String,
    pub body: String,
    pub project_id: Option<String>,
    pub conversation_id: Option<String>,
    pub turn_id: Option<String>,
    pub status: HubNotificationStatus,
    pub created_at: i64,
    /// Keep the version with the higher revision, whether from a list or an event.
    pub revision: u64,
}

#[derive(uniffi::Enum)]
pub enum HubNotificationStatus {
    Unread,
    Read,
    Answered,
    Dismissed,
    Other { name: String },
}

impl From<api::Notification> for HubNotification {
    fn from(n: api::Notification) -> Self {
        HubNotification {
            id: n.id,
            kind: n.kind,
            title: n.title,
            body: n.body,
            project_id: n.project_id,
            conversation_id: n.conversation_id,
            turn_id: n.turn_id,
            status: match n.status {
                api::NotificationStatus::Unread => HubNotificationStatus::Unread,
                api::NotificationStatus::Read => HubNotificationStatus::Read,
                api::NotificationStatus::Answered => HubNotificationStatus::Answered,
                api::NotificationStatus::Dismissed => HubNotificationStatus::Dismissed,
                api::NotificationStatus::Other(name) => HubNotificationStatus::Other { name },
            },
            created_at: n.created_at,
            revision: n.revision.value(),
        }
    }
}

#[derive(uniffi::Record)]
pub struct HubNotificationList {
    pub items: Vec<HubNotification>,
    pub unread: u32,
    pub revision: u64,
}

#[derive(uniffi::Record)]
pub struct HubSearchHit {
    pub conversation_id: String,
    pub title: String,
    pub project_id: String,
    pub project_name: String,
    pub color: String,
    pub updated_at: i64,
}

#[derive(uniffi::Record)]
pub struct HubDevice {
    pub id: String,
    pub name: String,
    pub platform: String,
    pub screen: bool,
    pub input: bool,
    pub elements: bool,
    pub online: bool,
    pub allow_control: bool,
    pub allow_agents: bool,
    pub last_seen: Option<i64>,
}

impl From<api::Device> for HubDevice {
    fn from(d: api::Device) -> Self {
        HubDevice {
            screen: d.caps.contains(&Capability::Screen),
            input: d.caps.contains(&Capability::Input),
            elements: d.caps.contains(&Capability::Elements),
            id: d.id,
            name: d.name,
            platform: d.platform.as_str().to_string(),
            online: d.online,
            allow_control: d.allow_control,
            allow_agents: d.allow_agents,
            last_seen: d.last_seen,
        }
    }
}

#[derive(uniffi::Record)]
pub struct HubDownload {
    pub bytes: u64,
    pub filename: Option<String>,
}

/// A decoded picture: premultiplied RGBA, rows packed.
#[derive(uniffi::Record)]
pub struct HubImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

#[derive(uniffi::Record)]
pub struct HubWebCookie {
    pub name: String,
    pub value: String,
    pub domain: String,
    pub path: String,
    pub secure: bool,
    pub http_only: bool,
}

// ------------------------------------------------------------------------------------------------ Markdown

/// Offsets are given twice: in UTF-8 bytes (Rust, Swift's `utf8` view) and in UTF-16 units (Kotlin, `NSString`).
#[derive(uniffi::Record)]
pub struct MdSpan {
    pub start: u32,
    pub end: u32,
    pub start_utf16: u32,
    pub end_utf16: u32,
    pub bold: bool,
    pub italic: bool,
    pub strike: bool,
    pub code: bool,
    pub link: Option<u32>,
}

#[derive(uniffi::Record)]
pub struct MdInline {
    pub text: String,
    pub spans: Vec<MdSpan>,
    pub links: Vec<String>,
}

/// Converts UTF-8 byte offsets of `text` into UTF-16 offsets, in one pass over the text.
struct Utf16Offsets {
    bytes: Vec<u32>,
    units: Vec<u32>,
}

impl Utf16Offsets {
    fn new(text: &str, offsets: impl Iterator<Item = u32>) -> Self {
        let mut bytes: Vec<u32> = offsets.collect();
        bytes.sort_unstable();
        bytes.dedup();
        let mut units = Vec::with_capacity(bytes.len());
        let (mut byte, mut unit) = (0u32, 0u32);
        let mut chars = text.chars();
        for &wanted in &bytes {
            while byte < wanted {
                let Some(c) = chars.next() else { break };
                byte += c.len_utf8() as u32;
                unit += c.len_utf16() as u32;
            }
            units.push(unit);
        }
        Self { bytes, units }
    }

    fn get(&self, byte: u32) -> u32 {
        self.bytes.binary_search(&byte).map_or(0, |i| self.units[i])
    }
}

impl From<&markdown::Inline> for MdInline {
    fn from(inline: &markdown::Inline) -> Self {
        use markdown::Style;
        let utf16 = Utf16Offsets::new(
            &inline.text,
            inline.spans.iter().flat_map(|s| [s.start, s.end]),
        );
        let spans = inline
            .spans
            .iter()
            .map(|s| MdSpan {
                start: s.start,
                end: s.end,
                start_utf16: utf16.get(s.start),
                end_utf16: utf16.get(s.end),
                bold: s.style.contains(Style::BOLD),
                italic: s.style.contains(Style::ITALIC),
                strike: s.style.contains(Style::STRIKE),
                code: s.style.contains(Style::CODE),
                link: s.link,
            })
            .collect();
        MdInline {
            text: inline.text.to_string(),
            spans,
            links: inline.links.clone(),
        }
    }
}

#[derive(uniffi::Enum)]
pub enum MdTokenKind {
    Keyword,
    Type,
    String,
    Number,
    Comment,
    Function,
    Constant,
    Attribute,
    Inserted,
    Deleted,
}

#[derive(uniffi::Record)]
pub struct MdToken {
    pub start: u32,
    pub end: u32,
    pub start_utf16: u32,
    pub end_utf16: u32,
    pub kind: MdTokenKind,
}

#[derive(uniffi::Enum)]
pub enum MdAlign {
    None,
    Left,
    Center,
    Right,
}

#[derive(uniffi::Record)]
pub struct MdListItem {
    pub task: Option<bool>,
    pub blocks: Vec<MdBlock>,
}

#[derive(uniffi::Enum)]
pub enum MdBlock {
    Paragraph {
        text: MdInline,
    },
    Heading {
        level: u8,
        text: MdInline,
    },
    Code {
        lang: Option<String>,
        text: String,
        tokens: Vec<MdToken>,
        first_line: u32,
    },
    /// A list (named so it does not hide Kotlin's `List`).
    ListBlock {
        start: Option<u64>,
        items: Vec<MdListItem>,
    },
    Quote {
        blocks: Vec<MdBlock>,
    },
    Table {
        align: Vec<MdAlign>,
        header: Option<Vec<MdInline>>,
        rows: Vec<Vec<MdInline>>,
    },
    Image {
        url: String,
        alt: String,
        title: String,
    },
    Rule,
    Question {
        question: String,
        options: Vec<String>,
    },
}

/// One row of a Markdown part. `id` is its position, which a block keeps while it grows and after it finished.
#[derive(uniffi::Record)]
pub struct MdBlockRow {
    pub id: u64,
    pub block: MdBlock,
}

fn token_kind(kind: markdown::TokenKind) -> MdTokenKind {
    use markdown::TokenKind as K;
    match kind {
        K::Keyword => MdTokenKind::Keyword,
        K::Type => MdTokenKind::Type,
        K::String => MdTokenKind::String,
        K::Number => MdTokenKind::Number,
        K::Comment => MdTokenKind::Comment,
        K::Function => MdTokenKind::Function,
        K::Constant => MdTokenKind::Constant,
        K::Attribute => MdTokenKind::Attribute,
        K::Inserted => MdTokenKind::Inserted,
        K::Deleted => MdTokenKind::Deleted,
    }
}

impl From<&Block> for MdBlock {
    fn from(block: &Block) -> Self {
        match block {
            Block::Paragraph(text) => MdBlock::Paragraph { text: text.into() },
            Block::Heading { level, text } => MdBlock::Heading {
                level: *level,
                text: text.into(),
            },
            Block::Code(code) => {
                let utf16 =
                    Utf16Offsets::new(&code.text, code.spans.iter().flat_map(|t| [t.start, t.end]));
                let tokens = code
                    .spans
                    .iter()
                    .map(|t| MdToken {
                        start: t.start,
                        end: t.end,
                        start_utf16: utf16.get(t.start),
                        end_utf16: utf16.get(t.end),
                        kind: token_kind(t.kind),
                    })
                    .collect();
                MdBlock::Code {
                    lang: code.lang.clone(),
                    text: code.text.to_string(),
                    tokens,
                    first_line: code.first_line,
                }
            }
            Block::List(list) => MdBlock::ListBlock {
                start: list.start,
                items: list
                    .items
                    .iter()
                    .map(|item| MdListItem {
                        task: item.task,
                        blocks: item.blocks.iter().map(MdBlock::from).collect(),
                    })
                    .collect(),
            },
            Block::Quote(blocks) => MdBlock::Quote {
                blocks: blocks.iter().map(MdBlock::from).collect(),
            },
            Block::Table(table) => MdBlock::Table {
                align: table
                    .align
                    .iter()
                    .map(|a| match a {
                        markdown::Align::None => MdAlign::None,
                        markdown::Align::Left => MdAlign::Left,
                        markdown::Align::Center => MdAlign::Center,
                        markdown::Align::Right => MdAlign::Right,
                    })
                    .collect(),
                header: table
                    .header
                    .as_ref()
                    .map(|h| h.iter().map(MdInline::from).collect()),
                rows: table
                    .rows
                    .iter()
                    .map(|r| r.iter().map(MdInline::from).collect())
                    .collect(),
            },
            Block::Image(image) => MdBlock::Image {
                url: image.url.clone(),
                alt: image.alt.clone(),
                title: image.title.clone(),
            },
            Block::Rule => MdBlock::Rule,
            Block::Question(q) => MdBlock::Question {
                question: q.question.clone(),
                options: q.options.clone(),
            },
        }
    }
}

// ------------------------------------------------------------------------------------------------ devices

#[derive(uniffi::Record, Clone, Copy)]
pub struct HubScreenSize {
    pub width: u32,
    pub height: u32,
}

impl From<HubScreenSize> for ScreenSize {
    fn from(s: HubScreenSize) -> Self {
        ScreenSize {
            width: s.width,
            height: s.height,
        }
    }
}

impl From<ScreenSize> for HubScreenSize {
    fn from(s: ScreenSize) -> Self {
        HubScreenSize {
            width: s.width,
            height: s.height,
        }
    }
}

#[derive(uniffi::Enum, Clone, Copy)]
pub enum HubMouseButton {
    Left,
    Middle,
    Right,
}

impl From<MouseButton> for HubMouseButton {
    fn from(b: MouseButton) -> Self {
        match b {
            MouseButton::Left => HubMouseButton::Left,
            MouseButton::Middle => HubMouseButton::Middle,
            MouseButton::Right => HubMouseButton::Right,
        }
    }
}

impl From<HubMouseButton> for MouseButton {
    fn from(b: HubMouseButton) -> Self {
        match b {
            HubMouseButton::Left => MouseButton::Left,
            HubMouseButton::Middle => MouseButton::Middle,
            HubMouseButton::Right => MouseButton::Right,
        }
    }
}

#[derive(uniffi::Enum)]
pub enum HubInputEvent {
    Move {
        x: i32,
        y: i32,
    },
    Down {
        x: i32,
        y: i32,
        button: HubMouseButton,
    },
    Up {
        x: i32,
        y: i32,
        button: HubMouseButton,
    },
    Wheel {
        x: i32,
        y: i32,
        dx: f64,
        dy: f64,
    },
    Key {
        code: String,
        down: bool,
    },
    Text {
        text: String,
    },
}

impl From<InputEvent> for HubInputEvent {
    fn from(e: InputEvent) -> Self {
        match e {
            InputEvent::Move { x, y } => HubInputEvent::Move { x, y },
            InputEvent::Down { x, y, button } => HubInputEvent::Down {
                x,
                y,
                button: button.into(),
            },
            InputEvent::Up { x, y, button } => HubInputEvent::Up {
                x,
                y,
                button: button.into(),
            },
            InputEvent::Wheel { x, y, dx, dy } => HubInputEvent::Wheel { x, y, dx, dy },
            InputEvent::Key { code, down } => HubInputEvent::Key { code, down },
            InputEvent::Text { text } => HubInputEvent::Text { text },
        }
    }
}

impl From<HubInputEvent> for InputEvent {
    fn from(e: HubInputEvent) -> Self {
        match e {
            HubInputEvent::Move { x, y } => InputEvent::Move { x, y },
            HubInputEvent::Down { x, y, button } => InputEvent::Down {
                x,
                y,
                button: button.into(),
            },
            HubInputEvent::Up { x, y, button } => InputEvent::Up {
                x,
                y,
                button: button.into(),
            },
            HubInputEvent::Wheel { x, y, dx, dy } => InputEvent::Wheel { x, y, dx, dy },
            HubInputEvent::Key { code, down } => InputEvent::Key { code, down },
            HubInputEvent::Text { text } => InputEvent::Text { text },
        }
    }
}

#[derive(uniffi::Enum)]
pub enum HubTarget {
    Element { id: u32 },
    Point { x: i32, y: i32 },
}

#[derive(uniffi::Enum)]
pub enum HubAction {
    Click {
        at: HubTarget,
        button: HubMouseButton,
        count: u8,
    },
    Move {
        at: HubTarget,
    },
    Drag {
        at: HubTarget,
        to_x: i32,
        to_y: i32,
    },
    Scroll {
        at: HubTarget,
        dx: i32,
        dy: i32,
    },
    Type {
        text: String,
    },
    Key {
        keys: String,
    },
    Open {
        target: String,
    },
    Wait {
        ms: u32,
    },
}

#[derive(uniffi::Enum)]
pub enum HubMark {
    Element { id: u32 },
    Rect { x: i32, y: i32, w: u32, h: u32 },
}

#[derive(uniffi::Enum)]
pub enum HubCall {
    Look {
        edge: u32,
    },
    Act {
        edge: u32,
        actions: Vec<HubAction>,
        confirm: Option<String>,
    },
    Show {
        text: String,
        marks: Vec<HubMark>,
    },
    Approve {
        agent: String,
        task: String,
    },
}

fn target(t: Target) -> HubTarget {
    match t {
        Target::Element(id) => HubTarget::Element { id },
        Target::Point { x, y } => HubTarget::Point { x, y },
    }
}

impl From<Action> for HubAction {
    fn from(a: Action) -> Self {
        match a {
            Action::Click { at, button, count } => HubAction::Click {
                at: target(at),
                button: button.into(),
                count,
            },
            Action::Move { at } => HubAction::Move { at: target(at) },
            Action::Drag { at, to_x, to_y } => HubAction::Drag {
                at: target(at),
                to_x,
                to_y,
            },
            Action::Scroll { at, dx, dy } => HubAction::Scroll {
                at: target(at),
                dx,
                dy,
            },
            Action::Type { text } => HubAction::Type { text },
            Action::Key { keys } => HubAction::Key { keys },
            Action::Open { target } => HubAction::Open { target },
            Action::Wait { ms } => HubAction::Wait { ms },
        }
    }
}

impl From<Call> for HubCall {
    fn from(call: Call) -> Self {
        match call {
            Call::Look { edge } => HubCall::Look { edge },
            Call::Act {
                edge,
                actions,
                confirm,
            } => HubCall::Act {
                edge,
                actions: actions.into_iter().map(Into::into).collect(),
                confirm,
            },
            Call::Show { text, marks } => HubCall::Show {
                text,
                marks: marks
                    .into_iter()
                    .map(|m| match m {
                        Mark::Element(id) => HubMark::Element { id },
                        Mark::Rect { x, y, w, h } => HubMark::Rect { x, y, w, h },
                    })
                    .collect(),
            },
            Call::Approve { agent, task } => HubCall::Approve { agent, task },
        }
    }
}

#[derive(uniffi::Record)]
pub struct HubElement {
    pub id: u32,
    pub role: String,
    pub label: Option<String>,
    pub value: Option<String>,
    pub focused: bool,
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
}

#[derive(uniffi::Record)]
pub struct HubPicture {
    pub width: u32,
    pub height: u32,
    pub jpeg: Vec<u8>,
}

#[derive(uniffi::Enum)]
pub enum HubCallAnswer {
    Screen {
        app: Option<String>,
        title: Option<String>,
        screen: HubScreenSize,
        elements: Vec<HubElement>,
        note: Option<String>,
        picture: HubPicture,
    },
    Shown,
    Approval {
        allowed: bool,
    },
}

impl From<HubCallAnswer> for CallAnswer {
    fn from(answer: HubCallAnswer) -> Self {
        match answer {
            HubCallAnswer::Screen {
                app,
                title,
                screen,
                elements,
                note,
                picture,
            } => CallAnswer::Screen(ScreenAnswer {
                app,
                title,
                screen: screen.into(),
                elements: elements
                    .into_iter()
                    .map(|e| Element {
                        id: e.id,
                        role: e.role,
                        label: e.label,
                        value: e.value,
                        focused: e.focused,
                        x: e.x,
                        y: e.y,
                        w: e.w,
                        h: e.h,
                    })
                    .collect(),
                note,
                picture: Picture {
                    width: picture.width,
                    height: picture.height,
                    jpeg: picture.jpeg,
                },
            }),
            HubCallAnswer::Shown => CallAnswer::Shown,
            HubCallAnswer::Approval { allowed } => CallAnswer::Approval(allowed),
        }
    }
}

#[derive(uniffi::Enum)]
pub enum HubSessionKind {
    View,
    Control,
    Agent,
}

#[derive(uniffi::Record)]
pub struct HubSessionInfo {
    pub id: u32,
    pub from: String,
    pub kind: HubSessionKind,
}

impl From<SessionInfo> for HubSessionInfo {
    fn from(s: SessionInfo) -> Self {
        let kind = match s.kind {
            SessionKind::View => HubSessionKind::View,
            SessionKind::Control => HubSessionKind::Control,
            SessionKind::Agent => HubSessionKind::Agent,
        };
        HubSessionInfo {
            id: s.id,
            from: s.from,
            kind,
        }
    }
}

/// A whole BGRA frame as one JPEG whose longest side is at most `edge`: the picture of a `Look`/`Act` answer.
#[uniffi::export]
pub fn encode_screen_picture(
    width: u32,
    height: u32,
    stride: u32,
    bgra: Vec<u8>,
    edge: u32,
) -> FfiResult<HubPicture> {
    let frame = Frame {
        width,
        height,
        stride: stride as usize,
        bgra: &bgra,
        dirty: None,
    };
    let picture = screen::encode_picture(&frame, edge, screen::DEFAULT_QUALITY)?;
    Ok(HubPicture {
        width: picture.width,
        height: picture.height,
        jpeg: picture.jpeg,
    })
}

#[derive(uniffi::Record)]
pub struct HubScreenPatch {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    /// BGRA, rows packed.
    pub bgra: Vec<u8>,
}

#[derive(uniffi::Object)]
pub struct HubRemoteScreen {
    screen: RemoteScreen,
}

#[uniffi::export]
impl HubRemoteScreen {
    pub fn session(&self) -> u32 {
        self.screen.session()
    }

    pub fn size(&self) -> HubScreenSize {
        self.screen.size().into()
    }

    pub fn control(&self) -> bool {
        self.screen.control()
    }

    /// The pixels that changed since the last call; after drawing them, call `presented`.
    pub fn take_changes(&self) -> Vec<HubScreenPatch> {
        self.screen
            .take_changes()
            .into_iter()
            .map(|p| HubScreenPatch {
                x: p.rect.x,
                y: p.rect.y,
                width: p.rect.w,
                height: p.rect.h,
                bgra: p.bgra,
            })
            .collect()
    }

    pub fn presented(&self) {
        self.screen.presented();
    }

    pub fn input(&self, events: Vec<HubInputEvent>) -> FfiResult<()> {
        let events: Vec<InputEvent> = events.into_iter().map(Into::into).collect();
        Ok(self.screen.input(&events)?)
    }

    /// Ends the session (`close` is taken by the generated AutoCloseable in Kotlin).
    pub fn end(&self) {
        self.screen.close();
    }
}

// ------------------------------------------------------------------------------------------------ events

#[derive(uniffi::Enum)]
pub enum HubConnectionState {
    Connecting,
    Online,
    Offline {
        reason: String,
    },
    /// The server refused the device link itself (e.g. an older server): chat works, devices do not.
    Unavailable {
        reason: String,
    },
    NeedsAccessLogin {
        url: String,
    },
    /// Show the app key field: Cloudflare's browser check stops the app.
    CloudflareChallenge {
        app_key_sent: bool,
    },
    Replaced,
    Refused {
        reason: String,
    },
    Disabled,
}

impl From<ConnectionState> for HubConnectionState {
    fn from(s: ConnectionState) -> Self {
        match s {
            ConnectionState::Connecting => HubConnectionState::Connecting,
            ConnectionState::Online => HubConnectionState::Online,
            ConnectionState::Offline { reason } => HubConnectionState::Offline { reason },
            ConnectionState::Unavailable { reason } => HubConnectionState::Unavailable { reason },
            ConnectionState::NeedsAccessLogin { url } => HubConnectionState::NeedsAccessLogin {
                url: url.to_string(),
            },
            ConnectionState::CloudflareChallenge { app_key_sent } => {
                HubConnectionState::CloudflareChallenge { app_key_sent }
            }
            ConnectionState::Replaced => HubConnectionState::Replaced,
            ConnectionState::Refused { reason } => HubConnectionState::Refused { reason },
            ConnectionState::Disabled => HubConnectionState::Disabled,
        }
    }
}

#[derive(uniffi::Record)]
pub struct HubPartChange {
    pub response: String,
    pub part: String,
    /// Rows of a Markdown part from this one on changed (`blocks(..., from: first_changed_block)`).
    pub first_changed_block: u32,
}

#[derive(uniffi::Enum)]
pub enum HubTurnChange {
    Replaced,
    Parts { parts: Vec<HubPartChange> },
    Finished { status: HubStatus },
}

#[derive(uniffi::Enum)]
pub enum HubAssistEvent {
    Started { account: String, model: String },
    Delta { text: String },
    Action { tool: String, input: String },
    Idle { error: Option<String> },
    Error { message: String },
    Stopped { reason: Option<String> },
}

impl From<AssistEvent> for HubAssistEvent {
    fn from(e: AssistEvent) -> Self {
        match e {
            AssistEvent::Started { account, model } => HubAssistEvent::Started { account, model },
            AssistEvent::Delta { text } => HubAssistEvent::Delta { text },
            AssistEvent::Action { tool, input } => HubAssistEvent::Action { tool, input },
            AssistEvent::Idle { error } => HubAssistEvent::Idle { error },
            AssistEvent::Error { message } => HubAssistEvent::Error { message },
            AssistEvent::Stopped { reason } => HubAssistEvent::Stopped { reason },
        }
    }
}

#[derive(uniffi::Enum)]
pub enum HubEvent {
    Connection {
        state: HubConnectionState,
    },
    /// The server's newest turns of an open conversation, replacing the local ones.
    Conversation {
        id: String,
        page: HubTurnPage,
    },
    /// More history is stored: `HubClient.turn_index` has more turns.
    IndexGrew {
        conversation: String,
    },
    Turn {
        conversation: String,
        turn: HubTurn,
        change: HubTurnChange,
    },
    Notification {
        notification: HubNotification,
    },
    Devices {
        devices: Vec<HubDevice>,
    },
    /// A viewed screen has changes: `HubRemoteScreen.take_changes`.
    ScreenChanged {
        session: u32,
    },
    ScreenResized {
        session: u32,
        size: HubScreenSize,
    },
    SessionClosed {
        session: u32,
        reason: String,
    },
    /// Who uses this device now.
    Hosting {
        sessions: Vec<HubSessionInfo>,
    },
    Assist {
        assist: String,
        event: HubAssistEvent,
    },
    SignedOut,
}

/// The latest version of every turn handed out, so `blocks` can answer for any of them.
#[derive(Default)]
struct TurnCache {
    turns: Mutex<HashMap<String, Arc<Turn>>>,
}

impl TurnCache {
    fn page(&self, page: api::TurnPage) -> HubTurnPage {
        for turn in &page.turns {
            self.keep(turn);
        }
        HubTurnPage {
            turns: page.turns.iter().map(|t| HubTurn::from(&**t)).collect(),
            has_more: page.has_more,
            revision: page.revision.value(),
        }
    }

    /// Keeps `turn` unless a newer version of it is already there.
    fn keep(&self, turn: &Arc<Turn>) -> Option<Arc<Turn>> {
        let mut turns = lock(&self.turns);
        match turns.get(&turn.id) {
            Some(current) if !turn.revision.is_newer_than(current.revision) => None,
            _ => turns.insert(turn.id.clone(), turn.clone()),
        }
    }

    /// Keeps the new version and says from which row each changed part differs.
    fn turn_change(&self, turn: &Arc<Turn>, change: TurnChange) -> HubTurnChange {
        let previous = self.keep(turn);
        match change {
            TurnChange::Replaced => HubTurnChange::Replaced,
            TurnChange::Finished(status) => HubTurnChange::Finished {
                status: status.into(),
            },
            TurnChange::Parts(parts) => HubTurnChange::Parts {
                parts: parts
                    .into_iter()
                    .map(|p| {
                        let first_changed_block =
                            first_changed_block(previous.as_deref(), turn, &p.response, &p.part);
                        HubPartChange {
                            response: p.response,
                            part: p.part,
                            first_changed_block,
                        }
                    })
                    .collect(),
            },
        }
    }

    fn blocks(&self, turn: &str, response: &str, part: &str) -> Option<Arc<[Arc<Block>]>> {
        let turn = lock(&self.turns).get(turn)?.clone();
        match find_part(&turn, response, part)? {
            api::Part::Text { blocks, .. } => Some(blocks.clone()),
            _ => None,
        }
    }

    fn text(&self, turn: &str, response: &str, part: &str) -> Option<String> {
        let turn = lock(&self.turns).get(turn)?.clone();
        match find_part(&turn, response, part)? {
            api::Part::Text { text, .. } | api::Part::Thinking { text, .. } => {
                Some(text.to_string())
            }
            api::Part::Tool(tool) => Some(tool.output.clone()),
            api::Part::Other { summary, .. } => Some(summary.clone()),
        }
    }
}

fn find_part<'a>(turn: &'a Turn, response: &str, part: &str) -> Option<&'a api::Part> {
    turn.responses
        .iter()
        .find(|r| r.id == response)?
        .parts
        .iter()
        .find(|p| p.id() == part)
}

fn first_changed_block(previous: Option<&Turn>, turn: &Turn, response: &str, part: &str) -> u32 {
    let blocks = |t: &Turn| match find_part(t, response, part) {
        Some(api::Part::Text { blocks, .. }) => Some(blocks.clone()),
        _ => None,
    };
    let (Some(before), Some(now)) = (previous.and_then(blocks), blocks(turn)) else {
        return 0;
    };
    before
        .iter()
        .zip(now.iter())
        .take_while(|(a, b)| Arc::ptr_eq(a, b))
        .count() as u32
}

fn hub_event(event: Event, cache: &TurnCache) -> HubEvent {
    match event {
        Event::Connection(state) => HubEvent::Connection {
            state: state.into(),
        },
        Event::Conversation {
            id,
            change: ConversationChange::Newest(page),
        } => HubEvent::Conversation {
            id,
            page: cache.page(page),
        },
        Event::Conversation {
            id,
            change: ConversationChange::IndexGrew,
        } => HubEvent::IndexGrew { conversation: id },
        Event::Turn {
            conversation,
            turn,
            change,
        } => {
            let change = cache.turn_change(&turn, change);
            HubEvent::Turn {
                conversation,
                turn: HubTurn::from(&*turn),
                change,
            }
        }
        Event::Notification(notification) => HubEvent::Notification {
            notification: notification.into(),
        },
        Event::Devices(devices) => HubEvent::Devices {
            devices: devices.into_iter().map(Into::into).collect(),
        },
        Event::Session(SessionEvent::Picture { session }) => HubEvent::ScreenChanged { session },
        Event::Session(SessionEvent::Resized { session, screen }) => HubEvent::ScreenResized {
            session,
            size: screen.into(),
        },
        Event::Session(SessionEvent::Closed { session, reason }) => {
            HubEvent::SessionClosed { session, reason }
        }
        Event::Session(SessionEvent::Hosting(sessions)) => HubEvent::Hosting {
            sessions: sessions.into_iter().map(Into::into).collect(),
        },
        Event::Assist { assist, event } => HubEvent::Assist {
            assist,
            event: event.into(),
        },
        Event::SignedOut => HubEvent::SignedOut,
    }
}

// ------------------------------------------------------------------------------------------------ the client

#[derive(uniffi::Record)]
pub struct HubConfig {
    pub server: String,
    /// On iPhone an App Group folder, shared with the broadcast extension.
    pub data_dir: String,
    pub device: HubDeviceInfo,
}

#[derive(uniffi::Object)]
pub struct HubClient {
    client: Client,
    cache: Arc<TurnCache>,
}

#[uniffi::export]
impl HubClient {
    /// `secrets`: the Keychain/Keystore; without it, files with mode 0600 in `data_dir`.
    #[uniffi::constructor]
    pub fn new(
        config: HubConfig,
        listener: Arc<dyn HubEventListener>,
        secrets: Option<Arc<dyn HubSecretStore>>,
    ) -> FfiResult<Arc<Self>> {
        let mut core_config = ClientConfig::new(
            parse_url(&config.server)?,
            PathBuf::from(config.data_dir),
            config.device.into(),
        );
        core_config.secrets = secrets.map(|s| Arc::new(ForeignSecrets(s)) as Arc<dyn SecretStore>);
        let cache = Arc::new(TurnCache::default());
        let events = cache.clone();
        let client = Client::new(core_config, move |event| {
            listener.on_event(hub_event(event, &events))
        })?;
        Ok(Arc::new(Self { client, cache }))
    }

    pub fn is_signed_in(&self) -> bool {
        self.client.is_signed_in()
    }

    pub fn house_url(&self) -> FfiResult<String> {
        Ok(self.client.house_url()?.to_string())
    }

    pub fn download_url(&self, path: String) -> FfiResult<String> {
        Ok(self.client.download_url(&path)?.to_string())
    }

    pub fn web_cookies(&self) -> Vec<HubWebCookie> {
        self.client
            .web_cookies()
            .into_iter()
            .map(|c| HubWebCookie {
                name: c.name,
                value: c.value,
                domain: c.domain,
                path: c.path,
                secure: c.secure,
                http_only: c.http_only,
            })
            .collect()
    }

    pub async fn login(&self, username: String, password: String) -> FfiResult<HubUser> {
        Ok(self.client.login(&username, &password).await?.into())
    }

    pub async fn change_password(
        &self,
        current: Option<String>,
        new: String,
    ) -> FfiResult<HubUser> {
        Ok(self
            .client
            .change_password(current.as_deref(), &new)
            .await?
            .into())
    }

    pub async fn logout(&self) -> FfiResult<()> {
        Ok(self.client.logout().await?)
    }

    /// The server's app key (nil forgets it); ask for it on `CoreError.CloudflareChallenge` or
    /// `HubConnectionState.CloudflareChallenge`.
    pub async fn set_app_key(&self, key: Option<String>) -> FfiResult<()> {
        Ok(self.client.set_app_key(key.as_deref()).await?)
    }

    pub fn has_app_key(&self) -> bool {
        self.client.has_app_key()
    }

    pub async fn set_access_cookie(&self, value: String) -> FfiResult<()> {
        Ok(self.client.set_access_cookie(&value).await?)
    }

    pub async fn me(&self) -> FfiResult<HubUser> {
        Ok(self.client.me().await?.into())
    }

    pub async fn meta(&self) -> FfiResult<HubMeta> {
        Ok(self.client.meta().await?.into())
    }

    pub async fn projects(&self) -> FfiResult<Vec<HubProject>> {
        Ok(self
            .client
            .projects()
            .await?
            .into_iter()
            .map(Into::into)
            .collect())
    }

    pub async fn create_project(&self, name: String) -> FfiResult<HubProject> {
        Ok(self.client.create_project(&name).await?.into())
    }

    pub async fn conversations(&self, project: String) -> FfiResult<Vec<HubConversation>> {
        Ok(self
            .client
            .conversations(&project)
            .await?
            .into_iter()
            .map(Into::into)
            .collect())
    }

    pub async fn create_conversation(
        &self,
        project: String,
        title: Option<String>,
    ) -> FfiResult<HubConversation> {
        Ok(self
            .client
            .create_conversation(&project, title.as_deref())
            .await?
            .into())
    }

    pub async fn open_conversation(&self, id: String) -> FfiResult<HubTurnPage> {
        Ok(self.cache.page(self.client.open_conversation(&id).await?))
    }

    pub async fn earlier_turns(
        &self,
        conversation: String,
        before: String,
    ) -> FfiResult<HubTurnPage> {
        Ok(self
            .cache
            .page(self.client.earlier_turns(&conversation, &before).await?))
    }

    pub async fn turn_index(&self, conversation: String) -> FfiResult<HubTurnIndex> {
        let index = self.client.turn_index(&conversation).await?;
        let turns = index
            .turns
            .into_iter()
            .map(|t| HubTurnSummary {
                id: t.id,
                created_at: t.created_at,
                weight: t.weight,
                status: t.status.into(),
            })
            .collect();
        Ok(HubTurnIndex {
            turns,
            revision: index.revision.value(),
        })
    }

    /// These turns, in the order asked.
    pub async fn turns(&self, ids: Vec<String>) -> FfiResult<Vec<HubTurn>> {
        let page = api::TurnPage {
            turns: self.client.turns(&ids).await?,
            has_more: false,
            revision: crate::revision::Revision::default(),
        };
        Ok(self.cache.page(page).turns)
    }

    pub async fn send(
        &self,
        conversation: String,
        prompt: String,
        accounts: Vec<HubAccountChoice>,
        attachments: Vec<String>,
    ) -> FfiResult<HubTurn> {
        let turn = self
            .client
            .send(&conversation, &prompt, &choices(accounts), &attachments)
            .await?;
        self.cache.keep(&turn);
        Ok(HubTurn::from(&*turn))
    }

    /// Finishes an interrupted turn in a new one.
    pub async fn continue_turn(
        &self,
        turn: String,
        accounts: Vec<HubAccountChoice>,
    ) -> FfiResult<HubTurn> {
        let turn = self.client.continue_turn(&turn, &choices(accounts)).await?;
        self.cache.keep(&turn);
        Ok(HubTurn::from(&*turn))
    }

    pub async fn rename_conversation(
        &self,
        id: String,
        title: String,
    ) -> FfiResult<HubConversation> {
        Ok(self.client.rename_conversation(&id, &title).await?.into())
    }

    pub async fn delete_conversation(&self, id: String) -> FfiResult<()> {
        Ok(self.client.delete_conversation(&id).await?)
    }

    /// Files uploaded for the next message and not sent yet.
    pub async fn draft_attachments(&self, conversation: String) -> FfiResult<Vec<HubAttachment>> {
        Ok(self
            .client
            .draft_attachments(&conversation)
            .await?
            .into_iter()
            .map(Into::into)
            .collect())
    }

    pub async fn delete_attachment(&self, id: String) -> FfiResult<()> {
        Ok(self.client.delete_attachment(&id).await?)
    }

    pub async fn cancel(&self, turn: String) -> FfiResult<()> {
        Ok(self.client.cancel(&turn).await?)
    }

    pub async fn full_part(&self, turn: String, part: String) -> FfiResult<HubPart> {
        Ok(HubPart::from(&self.client.full_part(&turn, &part).await?))
    }

    /// Rows of a Markdown part from `from` on, of the turn's latest version.
    pub fn blocks(
        &self,
        turn: String,
        response: String,
        part: String,
        from: u32,
    ) -> Vec<MdBlockRow> {
        let Some(blocks) = self.cache.blocks(&turn, &response, &part) else {
            return Vec::new();
        };
        blocks
            .iter()
            .enumerate()
            .skip(from as usize)
            .map(|(index, block)| MdBlockRow {
                id: index as u64,
                block: MdBlock::from(&**block),
            })
            .collect()
    }

    /// The whole text of a part, for copying.
    pub fn part_text(&self, turn: String, response: String, part: String) -> Option<String> {
        self.cache.text(&turn, &response, &part)
    }

    pub async fn notifications(&self, all: bool) -> FfiResult<HubNotificationList> {
        let filter = if all {
            api::NotificationFilter::All
        } else {
            api::NotificationFilter::Unread
        };
        let list = self.client.notifications(filter).await?;
        Ok(HubNotificationList {
            items: list.items.into_iter().map(Into::into).collect(),
            unread: list.unread,
            revision: list.revision.value(),
        })
    }

    /// The app came to the front or woke up: reads notifications now if the device link cannot bring them.
    pub fn refresh_notifications(&self) {
        self.client.refresh_notifications();
    }

    /// Low-power mode: notifications are read less often while the device link is down.
    pub fn set_power_saving(&self, saving: bool) {
        self.client.set_power_saving(saving);
    }

    pub async fn read_notification(&self, id: String) -> FfiResult<()> {
        Ok(self.client.read_notification(&id).await?)
    }

    pub async fn dismiss_notification(&self, id: String) -> FfiResult<()> {
        Ok(self.client.dismiss_notification(&id).await?)
    }

    pub async fn read_all_notifications(&self) -> FfiResult<()> {
        Ok(self.client.read_all_notifications().await?)
    }

    pub async fn search(&self, query: String) -> FfiResult<Vec<HubSearchHit>> {
        Ok(self
            .client
            .search(&query)
            .await?
            .into_iter()
            .map(|h| HubSearchHit {
                conversation_id: h.conversation_id,
                title: h.title,
                project_id: h.project_id,
                project_name: h.project_name,
                color: h.color,
                updated_at: h.updated_at,
            })
            .collect())
    }

    pub async fn upload(
        &self,
        conversation: String,
        path: String,
        progress: Option<Arc<dyn HubProgress>>,
    ) -> FfiResult<HubAttachment> {
        let report = move |sent: u64| {
            if let Some(progress) = &progress {
                progress.on_progress(sent);
            }
        };
        Ok(self
            .client
            .upload(&conversation, std::path::Path::new(&path), report)
            .await?
            .into())
    }

    /// Saves a server path to `dest` (which must not exist) with the login; returns the bytes written and the
    /// suggested name. Phones keep downloads inside the app, so no "from the internet" mark is set.
    pub async fn download(
        &self,
        path: String,
        dest: String,
        progress: Option<Arc<dyn HubProgress>>,
    ) -> FfiResult<HubDownload> {
        let report = move |written: u64| {
            if let Some(progress) = &progress {
                progress.on_progress(written);
            }
        };
        let saved = self
            .client
            .download(&path, std::path::Path::new(&dest), report, |_, _| Ok(()))
            .await?;
        Ok(HubDownload {
            bytes: saved.bytes,
            filename: saved.filename,
        })
    }

    /// Premultiplied RGBA, scaled so the longest side is at most `max_px`.
    pub async fn image(&self, url: String, max_px: u32) -> FfiResult<HubImage> {
        let image = self.client.image(&url, max_px, PixelFormat::Rgba).await?;
        Ok(HubImage {
            width: image.width,
            height: image.height,
            rgba: image.pixels.clone(),
        })
    }

    pub async fn devices(&self) -> FfiResult<Vec<HubDevice>> {
        Ok(self
            .client
            .devices()
            .await?
            .into_iter()
            .map(Into::into)
            .collect())
    }

    /// Whether the server allows sessions and agent calls at all (`DEVICE_CONTROL`); known once online.
    pub fn server_allows_device_control(&self) -> bool {
        self.client.server_allows_device_control()
    }

    pub fn known_devices(&self) -> Vec<HubDevice> {
        self.client
            .known_devices()
            .into_iter()
            .map(Into::into)
            .collect()
    }

    pub async fn remove_device(&self, id: String) -> FfiResult<()> {
        Ok(self.client.remove_device(&id).await?)
    }

    pub fn set_device(&self, allow_control: bool, allow_agents: bool) {
        self.client.set_device(allow_control, allow_agents);
    }

    pub fn set_device_name(&self, name: String) {
        self.client.set_device_name(&name);
    }

    /// Stop, Esc twice: ends agent calls, refuses the runs approved here, stops the live assistant on this device.
    pub fn stop_agents(&self) {
        self.client.stop_agents();
    }

    pub fn set_push(&self, push: HubPush) {
        self.client.set_push(push.into());
    }

    /// `false` while the broadcast extension speaks for this device; `true` when it ended.
    pub fn set_device_connection(&self, enabled: bool) {
        self.client.set_device_connection(enabled);
    }

    pub fn set_host(&self, host: Option<Arc<dyn HubDeviceHost>>) {
        self.client
            .set_host(host.map(|h| Arc::new(ForeignHost(h)) as Arc<dyn DeviceHost>));
    }

    /// Some(reason) while the device cannot be shown or used safely (e.g. locked); nil lifts it.
    pub fn set_hosting_blocked(&self, reason: Option<String>) {
        self.client.set_hosting_blocked(reason);
    }

    pub fn hosted_sessions(&self) -> Vec<HubSessionInfo> {
        self.client
            .hosted_sessions()
            .into_iter()
            .map(Into::into)
            .collect()
    }

    pub fn end_hosted_session(&self, session: u32) -> FfiResult<()> {
        Ok(self.client.end_hosted_session(session)?)
    }

    pub async fn open_device(&self, id: String, control: bool) -> FfiResult<Arc<HubRemoteScreen>> {
        Ok(Arc::new(HubRemoteScreen {
            screen: self.client.open_device(&id, control).await?,
        }))
    }

    pub async fn assist_start(
        &self,
        device: String,
        account: Option<String>,
        model: Option<String>,
        text: String,
    ) -> FfiResult<String> {
        Ok(self
            .client
            .assist_start(&device, account.as_deref(), model.as_deref(), &text)
            .await?)
    }

    pub fn assist_say(&self, assist: String, text: String) -> FfiResult<()> {
        Ok(self.client.assist_say(&assist, &text)?)
    }

    pub fn assist_stop(&self, assist: String) -> FfiResult<()> {
        Ok(self.client.assist_stop(&assist)?)
    }
}

/// The device socket and screen encoder alone, for the iPhone's broadcast extension (about 50 MB): no store, no
/// image cache, one runtime thread. Uses the app's login from `secrets` and the app's device id.
#[derive(uniffi::Object)]
pub struct HubDeviceLink {
    link: DeviceLink,
}

#[uniffi::export]
impl HubDeviceLink {
    #[uniffi::constructor]
    pub fn new(
        server: String,
        device: HubDeviceInfo,
        secrets: Arc<dyn HubSecretStore>,
        host: Arc<dyn HubDeviceHost>,
        listener: Arc<dyn HubEventListener>,
    ) -> FfiResult<Arc<Self>> {
        let cache = TurnCache::default();
        let link = DeviceLink::start(
            parse_url(&server)?,
            device.into(),
            Arc::new(ForeignSecrets(secrets)),
            Arc::new(ForeignHost(host)),
            move |event| listener.on_event(hub_event(event, &cache)),
        )?;
        Ok(Arc::new(Self { link }))
    }

    /// Stops the agents on this device, as `HubClient.stop_agents`.
    pub fn stop_agents(&self) {
        self.link.stop_agents();
    }

    /// Ends every session and the connection.
    pub fn end(&self) {
        self.link.close();
    }
}
