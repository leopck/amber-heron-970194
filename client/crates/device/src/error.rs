use std::time::Duration;

use agenthub_core::Error as CoreError;

use crate::platform::Permission;

/// Why a running call stopped before it finished.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum StopReason {
    #[error("the call was withdrawn")]
    Cancelled,
    #[error("the person moved the mouse and took over")]
    PersonMoved,
    #[error("the person pressed a key and took over")]
    PersonTyped,
    #[error("the person pressed Esc twice to stop the agent")]
    EscapeTwice,
    #[error("the person stopped sharing the screen")]
    SharingStopped,
}

#[derive(Debug, thiserror::Error)]
pub enum DeviceError {
    #[error(
        "{0} is not allowed for AgentHub on this device; its owner can turn it on in the system settings"
    )]
    PermissionMissing(Permission),
    #[error("element {0} is not in the last list; look again")]
    UnknownElement(u32),
    #[error("unknown key {0:?}")]
    UnknownKey(String),
    #[error(
        "cannot type the control character {0:?}: only text, line breaks and tabs can be typed; send keys with `key`"
    )]
    ControlCharacter(char),
    #[error("cannot open {0:?}: only an app name or an http(s) address")]
    BadOpenTarget(String),
    #[error("no app called {0:?} is installed")]
    AppNotFound(String),
    #[error("the person did not allow it, so nothing was done")]
    Refused,
    #[error(
        "the person did not allow the next step, so it and everything after it were not done; the steps before it ran"
    )]
    RefusedPartway,
    #[error("stopped: {0}")]
    Stopped(StopReason),
    #[error("no picture of the screen arrived within {0:?}")]
    NoPicture(Duration),
    #[error("the shared display changed (another monitor or resolution); look again before acting")]
    DisplayChanged,
    #[error("the screen is not being shared now")]
    NotShared,
    /// The system would not let input or reading through, e.g. into an app running as administrator or on the
    /// lock screen.
    #[error("{0}")]
    Blocked(String),
    #[error("{call} failed: {detail}")]
    Os { call: &'static str, detail: String },
}

impl DeviceError {
    pub(crate) fn os(call: &'static str, detail: impl ToString) -> Self {
        DeviceError::Os {
            call,
            detail: detail.to_string(),
        }
    }
}

impl From<StopReason> for DeviceError {
    fn from(reason: StopReason) -> Self {
        DeviceError::Stopped(reason)
    }
}

impl From<DeviceError> for CoreError {
    fn from(error: DeviceError) -> Self {
        match error {
            DeviceError::Stopped(StopReason::Cancelled) => CoreError::Cancelled,
            DeviceError::Refused
            | DeviceError::RefusedPartway
            | DeviceError::Blocked(_)
            | DeviceError::Stopped(_) => CoreError::Refused(error.to_string()),
            other => CoreError::Device(other.to_string()),
        }
    }
}

pub type Result<T, E = DeviceError> = std::result::Result<T, E>;
