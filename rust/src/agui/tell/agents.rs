//! The members that a session has started, as the subagents of its runs.

use std::collections::{BTreeMap, BTreeSet};

use super::stream::Stream;
use crate::agui::event::{Event as Told, Kind, SubagentOutcome};
use crate::session::ids::SessionId;
use crate::session::list::Child;

#[derive(Debug, Default)]
pub(super) struct Agents {
    /// Those that this run has named, and whether each is still at work.
    named: BTreeMap<SessionId, bool>,
}

fn told(id: &SessionId, kind: Kind) -> Told {
    Told {
        subagent_run_id: Some(id.to_string()),
        ..kind.into()
    }
}

impl Agents {
    /// Name those that have begun, and end those that are done.
    pub(super) fn follow(&mut self, children: &BTreeMap<SessionId, Child>, stream: &mut Stream) {
        for (id, child) in children.iter().filter(|(_, child)| child.at_work) {
            if self.named.contains_key(id) {
                continue;
            }
            self.named.insert(id.clone(), true);
            let started = Kind::SubagentStarted {
                name: child.name.clone(),
                description: Some(child.outcome.clone()),
            };
            stream.say(told(id, started));
        }
        let at_work = |id: &SessionId| children.get(id).is_some_and(|child| child.at_work);
        let done = self.at_work().into_iter().filter(|id| !at_work(id));
        for id in done.collect::<Vec<_>>() {
            self.end(&id, SubagentOutcome::Success, stream);
        }
    }

    fn at_work(&self) -> BTreeSet<SessionId> {
        let named = self.named.iter().filter(|(_, at_work)| **at_work);
        named.map(|(id, _)| id.clone()).collect()
    }

    fn end(&mut self, id: &SessionId, outcome: SubagentOutcome, stream: &mut Stream) {
        self.named.insert(id.clone(), false);
        let outcome = Some(outcome);
        stream.say(told(id, Kind::SubagentFinished { outcome }));
    }

    /// The run ends: whoever is at work goes on in another.
    pub(super) fn suspend(&mut self, stream: &mut Stream) {
        for id in self.at_work() {
            let interrupt_ids = Vec::new();
            self.end(&id, SubagentOutcome::Suspended { interrupt_ids }, stream);
        }
        self.named.clear();
    }
}
