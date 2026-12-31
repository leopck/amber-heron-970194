//! Where a conversation's turns come from: the list of all turns, light, and whole turns by id on demand.

use std::{future::Future, pin::Pin, sync::Arc};

use agenthub_core::{
    Client, Revision,
    api::{Part, Turn},
};
use gpui::SharedString;

use super::{prepare::turn_state, row::TurnState};

/// One turn in the conversation's index: enough to estimate its height before it is loaded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TurnSummary {
    pub id: SharedString,
    /// Bytes of prompt and answer text.
    pub weight: u32,
    pub state: TurnState,
}

/// Every turn of a conversation, oldest first, as the client knew it at `revision`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TurnIndex {
    pub turns: Vec<TurnSummary>,
    pub revision: Revision,
}

#[derive(Clone, Debug, thiserror::Error)]
#[error("{0}")]
pub struct SourceError(pub String);

impl From<agenthub_core::Error> for SourceError {
    fn from(e: agenthub_core::Error) -> Self {
        SourceError(e.to_string())
    }
}

pub type SourceFuture<T> = Pin<Box<dyn Future<Output = Result<T, SourceError>> + Send>>;

/// Runs off the drawing thread; both calls may take as long as a disk or network read.
pub trait TurnSource: Send + Sync + 'static {
    /// Every turn, oldest first.
    fn index(&self) -> SourceFuture<TurnIndex>;
    /// These turns, in the order asked.
    fn load(&self, ids: Vec<SharedString>) -> SourceFuture<Vec<Arc<Turn>>>;
    /// The whole output of a tool part the server sent shortened.
    fn full_output(&self, turn: SharedString, part: SharedString) -> SourceFuture<Arc<str>>;
}

/// A conversation on the server, through the client's local store.
pub struct ClientTurns {
    pub client: Client,
    pub conversation: String,
}

impl TurnSource for ClientTurns {
    fn index(&self) -> SourceFuture<TurnIndex> {
        let (client, conversation) = (self.client.clone(), self.conversation.clone());
        Box::pin(async move {
            let index = client.turn_index(&conversation).await?;
            let turns = index
                .turns
                .into_iter()
                .map(|t| TurnSummary { id: t.id.into(), weight: t.weight, state: turn_state(&t.status) })
                .collect();
            Ok(TurnIndex { turns, revision: index.revision })
        })
    }

    fn load(&self, ids: Vec<SharedString>) -> SourceFuture<Vec<Arc<Turn>>> {
        let client = self.client.clone();
        Box::pin(async move {
            let ids: Vec<String> = ids.iter().map(|id| id.to_string()).collect();
            Ok(client.turns(&ids).await?)
        })
    }

    fn full_output(&self, turn: SharedString, part: SharedString) -> SourceFuture<Arc<str>> {
        let client = self.client.clone();
        Box::pin(async move {
            match client.full_part(&turn, &part).await? {
                Part::Tool(tool) => Ok(tool.output.into()),
                other => Err(SourceError(format!("part {} of turn {turn} is not a tool call", other.id()))),
            }
        })
    }
}
