//! AgentHub's client core: everything the Mac, Windows, iPhone and Android apps share. No UI and no OS APIs.
pub mod api;
mod client;
pub mod config;
mod device;
mod download;
pub mod error;
pub mod event;
pub mod host;
mod images;
mod live;
pub mod markdown;
mod net;
mod notifications;
pub mod revision;
pub mod screen;
pub mod secret;
mod store;
mod sync;
mod turns;
mod upload;
mod wire;

#[cfg(feature = "bindings")]
mod bindings;
#[cfg(feature = "bindings")]
uniffi::setup_scaffolding!("agenthub");

pub use client::Client;
pub use config::{
    Capability, ClientConfig, DeviceInfo, Platform, PollIntervals, PushRegistration, PushTarget,
};
pub use device::{AgentStopper, DeviceLink, RemoteScreen};
pub use download::{MarkFromInternet, safe_file_name};
pub use error::{Error, Result};
pub use event::{
    AssistEvent, ConnectionState, ConversationChange, Event, PartRef, SessionEvent, TurnChange,
};
pub use host::{
    APPROVAL_TIMEOUT, Action, Call, CallAnswer, CancelToken, DeviceHost, Element, FrameSink,
    InputEvent, Mark, MouseButton, Picture, ScreenAnswer, ScreenSize, SessionInfo, SessionKind,
    Target,
};
pub use net::credentials::WebCookie;
pub use revision::Revision;
pub use secret::{FileSecretStore, SecretStore};
