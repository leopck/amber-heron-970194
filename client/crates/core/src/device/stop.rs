//! A Stop the server has not heard yet. The person pressed Stop while the device was offline (or the app quit before
//! the frame went out): it is kept, also across a restart, sent right after the next `hello`, and until then this
//! device refuses every agent call itself.
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::net::credentials::Credentials;

/// The frame, as text, so the writer can tell when it went out.
pub(crate) const AGENTS_STOP: &str = r#"{"t":"agents.stop"}"#;

pub(crate) struct PendingStop {
    pending: AtomicBool,
    credentials: Arc<Credentials>,
}

impl PendingStop {
    pub(crate) fn load(credentials: Arc<Credentials>) -> Self {
        let pending = credentials.pending_agents_stop().unwrap_or_else(|e| {
            log::warn!("whether a stop is pending could not be read ({e}); assuming one is");
            true
        });
        Self {
            pending: AtomicBool::new(pending),
            credentials,
        }
    }

    pub(crate) fn is_pending(&self) -> bool {
        self.pending.load(Ordering::SeqCst)
    }

    /// Remembered before anything is sent, so a crash in between still sends it later.
    pub(crate) fn remember(&self) {
        self.pending.store(true, Ordering::SeqCst);
        self.persist(true);
    }

    /// The frame was written to the server's connection.
    pub(crate) fn sent(&self) {
        if self.pending.swap(false, Ordering::SeqCst) {
            self.persist(false);
        }
    }

    fn persist(&self, pending: bool) {
        if let Err(e) = self.credentials.set_pending_agents_stop(pending) {
            log::warn!("the pending stop could not be saved: {e}");
        }
    }
}
