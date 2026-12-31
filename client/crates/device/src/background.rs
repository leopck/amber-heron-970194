//! Counts this crate's own background threads while tests run, so that live tests can check that none outlives the
//! capture it served.
use std::sync::atomic::{AtomicUsize, Ordering};

static RUNNING: AtomicUsize = AtomicUsize::new(0);

/// Held by a background thread for as long as it runs.
pub(crate) struct Running;

impl Running {
    pub fn start() -> Self {
        RUNNING.fetch_add(1, Ordering::SeqCst);
        Self
    }

    /// Background threads of this crate running now, for the Mac's live tests.
    #[cfg(target_os = "macos")]
    pub fn count() -> usize {
        RUNNING.load(Ordering::SeqCst)
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        RUNNING.fetch_sub(1, Ordering::SeqCst);
    }
}
