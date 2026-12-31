//! Where a conversation's turns come from: the list of all turns, light, and whole turns by id on demand.

use std::{future::Future, pin::Pin, sync::Arc};

use agenthub_core::api::Turn;
use gpui::SharedString;

/// One turn in the conversation's index: enough to estimate its height before it is loaded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TurnSummary {
    pub id: SharedString,
    /// Bytes of prompt and answer text.
    pub weight: u32,
}

#[derive(Clone, Debug, thiserror::Error)]
#[error("{0}")]
pub struct SourceError(pub String);

pub type SourceFuture<T> = Pin<Box<dyn Future<Output = Result<T, SourceError>> + Send>>;

/// Runs off the drawing thread; both calls may take as long as a disk or network read.
pub trait TurnSource: Send + Sync + 'static {
    /// Every turn, oldest first.
    fn index(&self) -> SourceFuture<Vec<TurnSummary>>;
    /// These turns, in the order asked.
    fn load(&self, ids: Vec<SharedString>) -> SourceFuture<Vec<Arc<Turn>>>;
}
