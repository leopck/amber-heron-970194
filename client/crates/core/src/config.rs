use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use url::Url;

use crate::secret::SecretStore;

/// How a [`crate::Client`] reaches its server and describes this device.
#[derive(Clone)]
pub struct ClientConfig {
    pub server: Url,
    /// The local store, image cache and (without `secrets`) the saved login live here.
    pub data_dir: PathBuf,
    pub device: DeviceInfo,
    /// Where the login cookies are kept. `None`: files in `data_dir` with mode 0600.
    pub secrets: Option<Arc<dyn SecretStore>>,
    /// How often notifications are read while the device link is down or missing.
    pub notification_poll: PollIntervals,
}

impl ClientConfig {
    pub fn new(server: Url, data_dir: PathBuf, device: DeviceInfo) -> Self {
        Self {
            server,
            data_dir,
            device,
            secrets: None,
            notification_poll: PollIntervals::default(),
        }
    }
}

/// Reading notifications from the server while the device link cannot bring them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PollIntervals {
    pub normal: Duration,
    /// While the app says power is short ([`crate::Client::set_power_saving`]).
    pub power_saving: Duration,
}

impl Default for PollIntervals {
    fn default() -> Self {
        Self {
            normal: Duration::from_secs(60),
            power_saving: Duration::from_secs(5 * 60),
        }
    }
}

/// This device as other devices of the same person see it (the `hello` frame of docs/DEVICES.md).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceInfo {
    /// 8 to 64 characters of `A-Z a-z 0-9 _ -`, stable for the installation.
    pub id: String,
    pub name: String,
    pub platform: Platform,
    pub caps: Vec<Capability>,
    pub allow_control: bool,
    pub allow_agents: bool,
    pub push: PushRegistration,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Platform {
    Mac,
    Windows,
    Ios,
    Android,
    #[serde(other)]
    Other,
}

impl Platform {
    pub fn as_str(self) -> &'static str {
        match self {
            Platform::Mac => "mac",
            Platform::Windows => "windows",
            Platform::Ios => "ios",
            Platform::Android => "android",
            Platform::Other => "other",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Capability {
    Screen,
    Input,
    Elements,
}

/// What `hello` says about push notifications. The server keeps the stored target unless told otherwise.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum PushRegistration {
    /// The `push` field is left out: the server keeps what it has.
    #[default]
    Keep,
    Set(PushTarget),
    /// `push: null`: the server forgets the stored target.
    Clear,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum PushTarget {
    Apns { token: String, sandbox: bool },
}
