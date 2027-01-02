//! The members that a session has started, as the subagents of its runs.

use std::collections::BTreeMap;

use serde_json::Value;

use super::stream::Stream;
use crate::agui::event::{Event as Told, Kind, SubagentOutcome};
use crate::session::ids::{CallId, SessionId};
use crate::session::list::Child;
use crate::session::reading::{Glance, Reading as _};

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

fn started(child: &Child, call: impl Fn(&CallId) -> String) -> Kind {
    Kind::SubagentStarted {
        name: child.name.clone(),
        description: Some(child.outcome.clone()),
        parent_tool_call_id: child.call.as_ref().map(call),
    }
}

impl Agents {
    /// Name those that have begun, and end those that are done; `words`: what was said of the one that
    /// this is about, `call`: what a call is told as.
    pub(super) fn follow(
        &mut self,
        now: &Glance,
        (words, call): (&str, impl Fn(&CallId) -> String),
        stream: &mut Stream,
    ) {
        let children = now.children();
        for (id, child) in children.iter().filter(|(_, child)| child.at_work) {
            if !self.named.contains_key(id) {
                self.named.insert(id.clone(), true);
                stream.say(told(id, started(child, &call)));
            }
        }
        for id in self.at_work() {
            if children.get(&id).is_some_and(|child| child.at_work) {
                continue;
            }
            let has_failed = now.worker_of(&id).is_some_and(|one| one.has_failed());
            self.end(&id, ended(has_failed, words.to_owned()), stream);
        }
    }

    fn at_work(&self) -> Vec<SessionId> {
        let named = self.named.iter().filter(|(_, at_work)| **at_work);
        named.map(|(id, _)| id.clone()).collect()
    }

    fn end(&mut self, id: &SessionId, kind: Kind, stream: &mut Stream) {
        self.named.insert(id.clone(), false);
        stream.say(told(id, kind));
    }

    /// The run ends: whoever is at work goes on in another, with its questions where it has some.
    pub(super) fn suspend(&mut self, now: &Glance, stream: &mut Stream) {
        let asks = now.out().asks;
        for id in self.at_work() {
            let own = asks.iter().filter(|ask| ask.from == id);
            let interrupt_ids = own.map(|ask| ask.id.to_string()).collect();
            let suspended = Kind::SubagentFinished {
                outcome: Some(SubagentOutcome::Suspended { interrupt_ids }),
                result: None,
            };
            self.end(&id, suspended, stream);
        }
        self.named.clear();
    }
}

/// How one ends whose last words are `words`.
fn ended(has_failed: bool, words: String) -> Kind {
    if has_failed {
        return Kind::SubagentError { message: words };
    }
    Kind::SubagentFinished {
        outcome: Some(SubagentOutcome::Success),
        result: (!words.is_empty()).then_some(Value::String(words)),
    }
}
