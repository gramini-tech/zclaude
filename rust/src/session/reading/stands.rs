//! Since when a session, and each that it has started, stands as it does.

use serde::Serialize;

use super::Glance;
use crate::session::event::{Body, Event};
use crate::session::ids::SessionId;
use crate::session::list::{Child, Item, Owner, Stage};

/// The word for its state and what was said last of its work, and since when both are so.
#[derive(Debug, Default)]
pub struct Stands {
    state: &'static str,
    status: Option<String>,
    since_ms: u64,
}

impl Stands {
    pub(super) const fn since_ms(&self) -> u64 {
        self.since_ms
    }
}

/// How a session that another one has started is, as far as that one's log tells.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Worker {
    #[serde(flatten)]
    pub child: Child,
    /// The words of [`super::State`]; `idle` once it is done.
    pub state: &'static str,
    /// What it said last of how far it is, or what it works on.
    pub status: Option<String>,
    pub since_ms: Option<u64>,
}

/// The word for one whose work did not come to an end that counts.
const FAILED: &str = "failed";

impl Worker {
    #[must_use]
    pub fn has_failed(&self) -> bool {
        self.state == FAILED
    }
}

impl Glance {
    pub(super) fn stands(&mut self, event: &Event) {
        // They are many, and no state begins or ends with them.
        if matches!(event.body, Body::Replied { .. } | Body::Ran { .. }) {
            return;
        }
        let state = self.state().word();
        let status = self.list.in_hand().and_then(Item::latest);
        if self.stands.state != state || self.stands.status != status {
            self.stands = Stands {
                state,
                status,
                since_ms: event.at_ms,
            };
        }
    }

    /// The sessions that it has started, with how each stands.
    pub fn workers(&self) -> impl Iterator<Item = (&SessionId, Worker)> {
        let children = self.children().iter();
        children.map(|(id, child)| (id, self.worker(id, child)))
    }

    /// The one of that id.
    #[must_use]
    pub fn worker_of(&self, id: &SessionId) -> Option<Worker> {
        Some(self.worker(id, self.children().get(id)?))
    }

    fn worker(&self, id: &SessionId, child: &Child) -> Worker {
        let own = |item: &&Item| item.owner == Owner::Child(id.clone());
        let items = self.list.items();
        // What it is at, else what it did last.
        let going = items
            .iter()
            .filter(own)
            .find(|item| item.stage == Stage::Going);
        let last = || items.iter().filter(own).max_by_key(|item| item.moved);
        let item = going.or_else(last);
        let asks = self.asks.open.iter().any(|open| open.from == *id);
        let has_failed = item.is_some_and(|item| item.stage == Stage::Errored);
        Worker {
            child: child.clone(),
            state: match (child.at_work, asks, has_failed) {
                (true, true, _) => "waiting",
                (true, false, _) => "working",
                (false, _, true) => FAILED,
                (false, _, false) => "idle",
            },
            status: item.map(|item| item.latest().unwrap_or_else(|| item.text().to_owned())),
            since_ms: item.map(|item| {
                item.status
                    .as_ref()
                    .map_or(item.added_ms, |said| said.at_ms)
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::session::event::{Author, Listed};
    use crate::session::list::{Added, Changed, ListChange};

    #[test]
    fn a_child_stands_as_its_item_says_since_that_was_said() {
        let by = Some(Author::Session {
            session: "k".into(),
        });
        let listed = |change| {
            Body::Listed(Listed {
                item: "a/i1".into(),
                change,
                by: by.clone(),
                heard: None,
            })
        };
        let status = ListChange::Set(Changed {
            status: Some("two of four pass".into()),
            ..Changed::default()
        });
        let bodies = [
            Body::Told {
                key: "child.k".into(),
                value: json!({"outcome": "the parser", "paths": ["src"]}),
                text: String::new(),
                quoted: None,
            },
            listed(ListChange::Add(Added::new("write the parser"))),
            listed(ListChange::Start),
            listed(status),
        ];
        let events = bodies.into_iter().zip(1..).map(|(body, seq)| Event {
            seq,
            at_ms: seq * 10,
            ms: None,
            body,
        });
        let events: Vec<Event> = events.collect();
        let worker = |upto: usize| {
            let glance = Glance::of(&events[..upto]);
            let (_, worker) = glance.workers().next().unwrap();
            (worker.state, worker.status, worker.since_ms)
        };
        assert_eq!(worker(1), ("working", None, None));
        assert_eq!(
            worker(3),
            ("working", Some("write the parser".into()), Some(20))
        );
        assert_eq!(
            worker(4),
            ("working", Some("two of four pass".into()), Some(40))
        );
    }
}
