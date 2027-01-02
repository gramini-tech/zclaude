//! The items of its own list that a session is at, as the steps of its runs.

use std::collections::BTreeMap;

use serde_json::json;

use super::stream::Stream;
use crate::agui::event::Kind;
use crate::session::ids::ItemId;
use crate::session::list::{List, Owner, Stage};

#[derive(Debug, Default)]
pub(super) struct Steps {
    /// Those that this run has begun, each by the words it had then: a step has no other name.
    begun: BTreeMap<ItemId, String>,
}

impl Steps {
    /// End those that are not worked on any more, and begin those that are now.
    pub(super) fn follow(&mut self, list: &List, stream: &mut Stream) {
        let is_at = |id: &ItemId| list.get(id).is_some_and(|item| item.stage == Stage::Going);
        let over = self.begun.extract_if(.., |id, _| !is_at(id));
        for (id, name) in over.collect::<Vec<_>>() {
            end(&id, name, stream);
        }
        let own = list.items().iter();
        let own = own.filter(|item| item.owner == Owner::Here && item.stage == Stage::Going);
        for item in own {
            let name = item.text();
            // Two of one name could not be told apart.
            let is_taken = self.begun.values().any(|taken| taken == name);
            if is_taken || self.begun.contains_key(&item.id) {
                continue;
            }
            self.begun.insert(item.id.clone(), name.to_owned());
            let step_name = name.to_owned();
            stream.mark(Kind::StepStarted { step_name }, json!({ "item": item.id }));
        }
    }

    /// The run ends: what is not done goes on in another.
    pub(super) fn end(&mut self, stream: &mut Stream) {
        for (id, name) in std::mem::take(&mut self.begun) {
            end(&id, name, stream);
        }
    }
}

fn end(id: &ItemId, step_name: String, stream: &mut Stream) {
    stream.mark(Kind::StepFinished { step_name }, json!({ "item": id }));
}
