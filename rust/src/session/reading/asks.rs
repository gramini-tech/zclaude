//! What a session has asked, and what it chose by itself.

use serde::Serialize;

use crate::session::ask::{Ask, Stops};
use crate::session::block::say_all;
use crate::session::event::{Body, Event};
use crate::session::ids::AskId;

/// An ask that nobody has answered, and since when it waits.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Open {
    #[serde(flatten)]
    pub ask: Ask,
    pub at_ms: u64,
    /// What led to it in plain words, for a surface that draws no blocks.
    pub words: String,
}

impl std::ops::Deref for Open {
    type Target = Ask;
    fn deref(&self) -> &Ask {
        &self.ask
    }
}

/// What the team chose without you: the ask, and its own answer to it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Assumed {
    pub ask: Ask,
    pub value: serde_json::Value,
}

#[derive(Debug, Clone, Default)]
pub(super) struct Asks {
    /// The longest wait first.
    pub open: Vec<Open>,
    pub assumed: Vec<Assumed>,
}

impl Asks {
    pub fn take(&mut self, event: &Event) {
        match &event.body {
            Body::Asked(ask) => self.asked(ask, event.at_ms),
            Body::Answered {
                ask,
                value,
                assumed,
                ..
            } => self.answered(ask, value, *assumed),
            // Nothing waits for an answer where nothing can take one.
            Body::Closed => self.open.clear(),
            _ => {}
        }
    }

    pub fn get(&self, id: &AskId) -> Option<&Ask> {
        let open = self.open.iter().find(|open| open.id == *id);
        open.map(|open| &open.ask)
    }

    /// Everything stands still until one of them is answered.
    pub fn stop_all(&self) -> bool {
        self.open.iter().any(|open| open.stops == Stops::All)
    }

    fn asked(&mut self, ask: &Ask, at_ms: u64) {
        let open = Open {
            ask: ask.clone(),
            at_ms,
            words: say_all(&ask.why),
        };
        match self.open.iter_mut().find(|held| held.id == ask.id) {
            Some(held) => *held = open,
            None => self.open.push(open),
        }
    }

    fn answered(&mut self, id: &AskId, value: &serde_json::Value, assumed: bool) {
        let open = self.open.iter().position(|open| open.id == *id);
        let open = open.map(|at| self.open.remove(at).ask);
        let before = self.assumed.iter().position(|a| a.ask.id == *id);
        let before = before.map(|at| self.assumed.remove(at).ask);
        if assumed && let Some(ask) = open.or(before) {
            self.assumed.push(Assumed {
                ask,
                value: value.clone(),
            });
        }
    }
}
