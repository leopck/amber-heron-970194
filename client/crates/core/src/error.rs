use url::Url;

/// Everything that can go wrong in this crate. Cloneable, so an error can travel inside an [`crate::Event`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("not signed in")]
    SignedOut,
    #[error("Cloudflare Access needs a login at {0}")]
    NeedsAccessLogin(Url),
    /// Cloudflare in front of the server answers with its browser check (`cf-mitigated: challenge`), which an app
    /// cannot and must not pass. The way through is the app key and a Cloudflare rule that lets it skip the check.
    #[error("{}", challenge_message(*app_key_sent))]
    CloudflareChallenge { app_key_sent: bool },
    #[error("{message}")]
    Server { status: u16, message: String },
    #[error("network: {0}")]
    Network(String),
    /// The server (or something on the way) took the request and gave no answer within the limit.
    #[error("The server did not answer in time")]
    TimedOut,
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

fn challenge_message(app_key_sent: bool) -> &'static str {
    if app_key_sent {
        "Cloudflare still asks for a browser check although the app key was sent: the key is not the one in the \
         server's Cloudflare rule, or the check comes from a setting a rule cannot skip (Bot Fight Mode)"
    } else {
        "Cloudflare in front of this server asks for a browser check, which an app cannot pass. Enter this \
         server's app key (its Cloudflare rule lets requests with the key through)"
    }
}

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
        if e.is_timeout() {
            return Error::TimedOut;
        }
        Error::Network(e.to_string())
    }
}

impl Error {
    /// No answer came: the network is gone, or the connection died or stalled. The request may have reached the
    /// server all the same.
    pub fn is_no_answer(&self) -> bool {
        matches!(self, Error::Network(_) | Error::TimedOut)
    }

    /// The server's answer cannot be had for now: no answer, or Cloudflare stops the app before the server (its
    /// browser check, an Access login). What is stored here is shown meanwhile; the connection state tells why.
    pub fn is_out_of_reach(&self) -> bool {
        self.is_no_answer()
            || matches!(
                self,
                Error::CloudflareChallenge { .. } | Error::NeedsAccessLogin(_)
            )
    }
}

/// Only the kind and place: serde's own text can quote a value from the body (a message, an answer), which must
/// not reach an error shown or logged.
impl From<serde_json::Error> for Error {
    fn from(e: serde_json::Error) -> Self {
        Error::Protocol(format!(
            "the answer is not the expected JSON ({:?} error at line {}, column {})",
            e.classify(),
            e.line(),
            e.column()
        ))
    }
}
