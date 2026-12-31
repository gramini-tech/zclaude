//! Where a session stands after the events that were told: what it is and does, what it is set to,
//! what the model has not read yet and what a rewind took back.

use serde_json::{Value, json};

use super::state;
use crate::session::event::{Author, Body, Event};
use crate::session::ids::ItemId;
use crate::session::options::Chosen;
use crate::session::reading::{Glance, Reading as _, live};

#[derive(Debug, Default)]
pub(super) struct Standing {
    pub(super) glance: Glance,
    chosen: Chosen,
    held: Held,
    undone: Vec<(u64, u64)>,
}

impl Standing {
    /// Take one event; whether whoever draws has to know of it before the event itself is told.
    pub(super) fn take(&mut self, event: &Event, past: super::Past<'_>) -> bool {
        let is_busy = !self.glance.unanswered().is_empty();
        self.glance.take(event);
        self.chosen.take(event);
        let goes_back = matches!(event.body, Body::Rewound { .. });
        if goes_back {
            self.went_back(&past());
        }
        self.held.take(event, is_busy) || goes_back
    }

    fn went_back(&mut self, events: &[Event]) {
        let still = live(events);
        self.undone = gone(events, &still);
        self.glance = Glance::of(still.iter().copied());
        self.chosen = Chosen::default();
        for event in still {
            self.chosen.take(event);
        }
    }

    pub(super) fn state(&self) -> Value {
        let mut state = state::of(&self.glance, &self.chosen);
        if let Some(fields) = state.as_object_mut() {
            let turn = !self.glance.unanswered().is_empty();
            fields.insert("turn".to_owned(), turn.into());
            fields.insert("held".to_owned(), json!(self.held.names()));
            fields.insert("undone".to_owned(), json!(self.undone));
        }
        state
    }
}

/// The stretches of `events` that are not among those that `still` count, each by the numbers of
/// its first event and its last.
fn gone(events: &[Event], still: &[&Event]) -> Vec<(u64, u64)> {
    let mut still = still.iter().map(|event| event.seq).peekable();
    let mut out: Vec<(u64, u64)> = Vec::new();
    let mut goes_on = false;
    for event in events {
        let counts = still.next_if_eq(&event.seq).is_some();
        match out.last_mut().filter(|_| goes_on) {
            _ if counts => {}
            Some(stretch) => stretch.1 = event.seq,
            None => out.push((event.seq, event.seq)),
        }
        goes_on = !counts;
    }
    out
}

/// What a person said while the model was at work and it has not read, each with its event.
#[derive(Debug, Default)]
struct Held(Vec<(u64, ItemId)>);

impl Held {
    /// Whether the event changed it.
    fn take(&mut self, event: &Event, is_busy: bool) -> bool {
        let before = self.0.len();
        match &event.body {
            Body::Said {
                id,
                by: Author::Owner { .. },
                ..
            } if is_busy => self.0.push((event.seq, id.clone())),
            Body::Replied { upto, .. } => self.0.retain(|(seq, _)| seq > upto),
            Body::Ended { said, .. } => self.0.retain(|(_, id)| !said.contains(id)),
            Body::Rewound { .. } => self.0.clear(),
            _ => {}
        }
        before != self.0.len()
    }

    fn names(&self) -> Vec<&ItemId> {
        self.0.iter().map(|(_, id)| id).collect()
    }
}
