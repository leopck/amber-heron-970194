use url::Url;

/// Everything that can go wrong in this crate. Cloneable, so an error can travel inside an [`crate::Event`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("not signed in")]
    SignedOut,
    #[error("Cloudflare Access needs a login at {0}")]
    NeedsAccessLogin(Url),
    #[error("{message}")]
    Server { status: u16, message: String },
    #[error("network: {0}")]
    Network(String),
    #[error("the server sent something unexpected: {0}")]
    Protocol(String),
    #[error("local store: {0}")]
    Store(String),
    #[error("file: {0}")]
    Io(String),
    #[error("image: {0}")]
    Image(String),
    #[error("{0}")]
    Refused(String),
    #[error("the device connection is not open")]
    NotConnected,
    #[error("cancelled")]
    Cancelled,
    #[error("{0}")]
    Device(String),
    #[error("not supported on this device: {0}")]
    Unsupported(String),
    #[error("the client was shut down")]
    Closed,
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Io(e.to_string())
    }
}

impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        Error::Store(e.to_string())
    }
}

impl From<reqwest::Error> for Error {
    fn from(e: reqwest::Error) -> Self {
        Error::Network(e.to_string())
    }
}

impl From<serde_json::Error> for Error {
    fn from(e: serde_json::Error) -> Self {
        Error::Protocol(e.to_string())
    }
}
