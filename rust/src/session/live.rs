//! Words on their way: what a reply says while it is written.

use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;

use super::ids::{CallId, ItemId};

/// Words as they come, before the event that holds them. Nobody has to listen, and nothing here
/// is kept: the event replaces it.
#[derive(Debug, Clone)]
pub struct Live(broadcast::Sender<Delta>);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Delta {
    /// The item that the finished event will carry.
    pub item: ItemId,
    #[serde(flatten)]
    pub of: DeltaOf,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeltaOf {
    Text(String),
    Thinking(String),
    /// It begins to write a call.
    Call(Called),
    /// It writes on at what one is called with.
    Input(Input),
    /// What came so far is void: the model is asked again.
    Again(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Called {
    pub id: CallId,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Input {
    pub call: CallId,
    /// More of its JSON, cut wherever it was sent.
    pub more: String,
}

impl Delta {
    /// Join `next` to it, where that goes on with the same words; else it comes back.
    pub fn join(&mut self, next: Self) -> Option<Self> {
        if self.item != next.item {
            return Some(next);
        }
        match (&mut self.of, &next.of) {
            (DeltaOf::Text(words), DeltaOf::Text(more))
            | (DeltaOf::Thinking(words), DeltaOf::Thinking(more)) => words.push_str(more),
            (DeltaOf::Input(input), DeltaOf::Input(more)) if input.call == more.call => {
                input.more.push_str(&more.more);
            }
            _ => return Some(next),
        }
        None
    }
}

impl Default for Live {
    fn default() -> Self {
        Self(broadcast::channel(1024).0)
    }
}

impl Live {
    pub fn send(&self, delta: Delta) {
        let _ = self.0.send(delta);
    }

    #[must_use]
    pub fn follow(&self) -> broadcast::Receiver<Delta> {
        self.0.subscribe()
    }
}
