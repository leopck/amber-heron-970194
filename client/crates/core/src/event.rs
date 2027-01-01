//! What a [`crate::Client`] tells the app, through the callback given to [`crate::Client::new`]. Called on the
//! client's own threads; an app hands it to its UI thread.
use std::sync::Arc;

use url::Url;

use crate::api::{Device, Notification, Status, Turn, TurnPage};
use crate::host::{ScreenSize, SessionInfo};

#[derive(Clone, Debug)]
pub enum Event {
    /// The state of the connection to the server (the device socket, which also brings notifications).
    Connection(ConnectionState),
    /// May arrive before the page `open_conversation` returns: show the page with the higher revision.
    Conversation {
        id: String,
        change: ConversationChange,
    },
    /// Keep the turn with the higher revision when it also arrives from a page or `turns`.
    Turn {
        conversation: String,
        turn: Arc<Turn>,
        change: TurnChange,
    },
    /// Keep the version with the higher revision when it also arrives in a list from `notifications`.
    Notification(Notification),
    Devices(Vec<Device>),
    Session(SessionEvent),
    Assist {
        assist: String,
        event: AssistEvent,
    },
    /// The login ended (signed out here, elsewhere, or it ran out). Sign in again with [`crate::Client::login`].
    SignedOut,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConnectionState {
    Connecting,
    Online,
    /// Lost; the client tries again by itself.
    Offline {
        reason: String,
    },
    /// The server is reachable but refused the device link itself (an older server without it, or a refusal):
    /// chat works, devices and live notifications do not. Tried again every few minutes, and at once when the login,
    /// the Access cookie or `set_device_connection` changes.
    Unavailable {
        reason: String,
    },
    /// Cloudflare Access wants a login: show `url` in a web view, then hand the `CF_Authorization` cookie to
    /// [`crate::Client::set_access_cookie`].
    NeedsAccessLogin {
        url: Url,
    },
    /// Cloudflare in front of the server answers with its browser check: ask for the app key (see
    /// [`crate::Client::set_app_key`]). Tried again when the key changes, otherwise every few minutes.
    CloudflareChallenge {
        app_key_sent: bool,
    },
    /// Another connection took over this device id (close code 4409). Only `set_device_connection(true)` connects again.
    Replaced,
    /// The server refused this device (close code 4403/4404, or 4400 for a bad hello). Not retried.
    Refused {
        reason: String,
    },
    /// `set_device_connection(false)`, or signed out.
    Disabled,
}

#[derive(Clone, Debug)]
pub enum ConversationChange {
    /// The server's newest turns, replacing what `open_conversation` returned from the local store.
    Newest(TurnPage),
    /// More of the conversation's history is stored: [`crate::Client::turn_index`] has more turns.
    IndexGrew,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TurnChange {
    /// Anything may have changed.
    Replaced,
    /// These parts changed (and possibly statuses). Empty: only a status or other detail changed.
    Parts(Vec<PartRef>),
    /// The turn finished; it will not change any more.
    Finished(Status),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct PartRef {
    pub response: String,
    pub part: String,
}

#[derive(Clone, Debug, PartialEq)]
pub enum SessionEvent {
    /// A viewed screen has new pictures: [`crate::RemoteScreen::take_changes`].
    Picture {
        session: u32,
    },
    Resized {
        session: u32,
        screen: ScreenSize,
    },
    Closed {
        session: u32,
        reason: String,
    },
    /// Who uses this device now (the same list [`crate::DeviceHost::session_changed`] gets).
    Hosting(Vec<SessionInfo>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AssistEvent {
    Started {
        account: String,
        model: String,
    },
    /// Text the agent says.
    Delta {
        text: String,
    },
    /// A tool the agent used; `input` is its JSON.
    Action {
        tool: String,
        input: String,
    },
    /// Done with the instruction; it listens for the next one.
    Idle {
        error: Option<String>,
    },
    Error {
        message: String,
    },
    Stopped {
        reason: Option<String>,
    },
}
