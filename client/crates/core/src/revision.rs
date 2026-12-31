//! Which of two versions of the same thing is newer. Core hands out data along several paths that can reach the
//! app in any order (the value an async call returns, and events from other threads); every such value carries the
//! revision at which core produced it, so an app keeps the higher one and an older value never replaces a newer one.
use std::sync::atomic::{AtomicU64, Ordering};

/// Compare only revisions from one process. `Revision::default()` is older than anything core produced.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Revision(u64);

impl Revision {
    /// A revision from a number, for tests and benches that need two distinct ones. Core never mixes these with
    /// its own: compare only revisions from one source.
    pub fn from_value(value: u64) -> Revision {
        Revision(value)
    }

    pub fn value(self) -> u64 {
        self.0
    }

    /// Whether a value of this revision may replace one of `current`.
    pub fn is_newer_than(self, current: Revision) -> bool {
        self > current
    }
}

static LAST: AtomicU64 = AtomicU64::new(0);

/// A revision higher than every one handed out before.
pub(crate) fn next() -> Revision {
    Revision(LAST.fetch_add(1, Ordering::SeqCst) + 1)
}
