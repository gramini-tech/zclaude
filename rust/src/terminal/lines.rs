//! The lines of the holders that the daemon has now: which terminals there are, and how each is.

use std::collections::BTreeMap;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::sync::{mpsc, watch};

use crate::wire::made::{Facts, Told, told};

/// So long somebody waits who looks at a terminal that is not there.
const OPENS: Duration = Duration::from_secs(2);

pub(super) struct Lines {
    pub held: watch::Sender<BTreeMap<String, Line>>,
    /// Told whenever a terminal comes, goes or is another than before.
    changed: Box<dyn Fn(Value) + Send + Sync>,
}

/// The line of one holder.
pub(super) struct Line {
    pub number: u64,
    pub says: mpsc::UnboundedSender<Told>,
    pub facts: Facts,
}

impl Lines {
    pub(super) fn new(changed: Box<dyn Fn(Value) + Send + Sync>) -> Self {
        Self {
            held: watch::Sender::default(),
            changed,
        }
    }

    /// Wait until `id` is there. Whoever opens one looks at it with the same breath, and a holder dials
    /// again after the daemon was started anew.
    pub(super) async fn comes(&self, id: &str) {
        let mut held = self.held.subscribe();
        let comes = held.wait_for(|held| held.contains_key(id));
        let _ = tokio::time::timeout(OPENS, comes).await;
    }

    /// Say something to the holder of `id`. `None`: there is none.
    pub(super) fn tells(&self, id: &str, is: told::Is) -> Option<()> {
        let held = self.held.borrow();
        held.get(id)?.says.send(Told { is: Some(is) }).ok()
    }

    /// The terminal that is there for the question `ask`.
    pub(super) fn of_ask(&self, ask: &str) -> Option<String> {
        let held = self.held.borrow();
        let is_its =
            |(_, line): &(&String, &Line)| line.facts.ask == ask && line.facts.ended.is_none();
        held.iter().find(is_its).map(|(id, _)| id.clone())
    }

    /// The terminal `id` is as its `line` says.
    pub(super) fn stands(&self, id: &str, line: Line) {
        self.held.send_modify(|held| {
            held.insert(id.to_owned(), line);
        });
        (self.changed)(json!({ "kind": "terminal", "id": id }));
    }

    /// The line `number` of `id` is over. The terminal is there again when its holder has dialled anew.
    pub(super) fn loses(&self, id: &str, number: u64) {
        self.held.send_if_modified(|held| {
            let was_its = held.get(id).is_some_and(|line| line.number == number);
            was_its.then(|| held.remove(id)).is_some()
        });
        (self.changed)(json!({ "kind": "terminal", "id": id }));
    }
}
