//! The one log of a session that is at work, shared by everything in its worker: the harness
//! writes what happens, orders become events here, and whoever follows is told that it grew.

use std::collections::HashSet;
use std::sync::{Mutex, MutexGuard, PoisonError};

use serde_json::Value;
use tokio::sync::watch;

use super::ask::Ask;
use super::event::{Body, Event, Opened, TurnEnd};
use super::ids::{AskId, ItemId, SessionId};
use super::log::{LogError, Writer};
use super::order::{Order, Refused, What};
use super::pile::Piles;
use super::reading::{Glance, Now, Reading as _};
use crate::model::paths::Home;

#[derive(Debug)]
pub struct Journal {
    inner: Mutex<Inner>,
    grew: watch::Sender<u64>,
    piles: Piles,
    opened: Opened,
    home: Home,
}

#[derive(Debug)]
struct Inner {
    log: Writer,
    glance: Glance,
    /// Every item id used, so that a repeat has no effect.
    items: HashSet<ItemId>,
    answered: HashSet<AskId>,
}

impl Inner {
    fn note(&mut self, event: &Event) {
        match &event.body {
            Body::Said { id, .. } => {
                self.items.insert(id.clone());
            }
            Body::Answered { ask, .. } => {
                self.answered.insert(ask.clone());
            }
            _ => {}
        }
        self.glance.take(event);
    }

    fn append(&mut self, body: Body, ms: Option<u64>) -> Result<Event, LogError> {
        let event = self.log.append_timed(body, ms)?;
        self.note(&event);
        Ok(event)
    }
}

/// What became of an order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Taken {
    /// For the harness to act on.
    New,
    /// It had its effect the first time it was sent.
    Again,
}

impl Journal {
    /// Go on with session `id`, as its one writer.
    pub fn resume(home: &Home, id: &SessionId) -> Result<Self, LogError> {
        let log = Writer::resume(home, id)?;
        let piles = log.piles();
        let mut inner = Inner {
            glance: Glance::default(),
            items: HashSet::new(),
            answered: HashSet::new(),
            log,
        };
        for event in inner.log.read()? {
            inner.note(&event);
        }
        let opened = inner
            .glance
            .opened()
            .cloned()
            .ok_or_else(|| LogError::Missing(id.0.clone()))?;
        let last = inner.log.last();
        Ok(Self {
            inner: Mutex::new(inner),
            grew: watch::Sender::new(last),
            piles,
            opened,
            home: home.clone(),
        })
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn append(&self, body: Body) -> Result<Event, LogError> {
        self.append_timed(body, None)
    }

    /// Append something finished that took `ms`.
    pub fn append_timed(&self, body: Body, ms: Option<u64>) -> Result<Event, LogError> {
        let event = self.lock().append(body, ms)?;
        self.grew.send_replace(event.seq);
        Ok(event)
    }

    /// End the turn, unless something was said that it has not read (after event `upto`): then
    /// nothing is written, and the turn goes on. One step, so that no prompt falls in between.
    pub fn end(&self, upto: Option<u64>, how: TurnEnd) -> Result<bool, LogError> {
        let mut inner = self.lock();
        let said = inner.glance.unanswered().to_vec();
        if let Some(upto) = upto
            && inner.glance.said_after(upto)
        {
            return Ok(false);
        }
        if said.is_empty() {
            return Ok(true);
        }
        let event = inner.append(Body::Ended { said, how }, None)?;
        drop(inner);
        self.grew.send_replace(event.seq);
        Ok(true)
    }

    /// An order's effect on the log. What is refused leaves nothing behind.
    pub fn take(&self, order: &Order) -> Result<Taken, Refused> {
        let mut inner = self.lock();
        if inner.glance.is_closed() {
            return Err(Refused::Over);
        }
        let body = match &order.what {
            What::Say { content } => {
                let id = ItemId(order.id.0.clone());
                if inner.items.contains(&id) {
                    return Ok(Taken::Again);
                }
                if content.is_empty() {
                    return Err(Refused::Invalid("there is nothing in it".to_owned()));
                }
                Body::Said {
                    id,
                    by: order.by.clone(),
                    content: content.clone(),
                }
            }
            What::Answer { ask, value } => {
                let Some(open) = inner.glance.ask(ask) else {
                    return Err(if inner.answered.contains(ask) {
                        Refused::Answered(ask.clone())
                    } else {
                        Refused::NoAsk(ask.clone())
                    });
                };
                open.check(value).map_err(Refused::Invalid)?;
                Body::Answered {
                    ask: ask.clone(),
                    by: order.by.clone(),
                    value: open.loggable(value),
                    assumed: false,
                }
            }
            What::Set { values } => Body::Set {
                values: values.clone(),
            },
            What::End => Body::Closed,
            What::Stop | What::Rewind { .. } | What::Compact => return Ok(Taken::New),
            What::Other(_) => {
                return Err(Refused::Cannot(
                    "this version does not know that order".to_owned(),
                ));
            }
        };
        let event = inner
            .append(body, None)
            .map_err(|error| Refused::Invalid(format!("it could not be written: {error}")))?;
        drop(inner);
        self.grew.send_replace(event.seq);
        Ok(Taken::New)
    }

    /// Ask, and get the answer when it comes (`None`: the ask is gone without one).
    pub async fn ask(&self, ask: Ask) -> Result<Option<Value>, LogError> {
        let id = ask.id.clone();
        let asked = self.append(Body::Asked(ask))?.seq;
        let mut grew = self.grew.subscribe();
        loop {
            if self.lock().glance.ask(&id).is_none() {
                break;
            }
            if grew.changed().await.is_err() {
                return Ok(None);
            }
        }
        let answer = super::log::read(&self.home, &self.opened.id, asked)?
            .into_iter()
            .rev()
            .find_map(|event| match event.body {
                Body::Answered { ask, value, .. } if ask == id => Some(value),
                _ => None,
            });
        Ok(answer)
    }

    /// Told the last event's number each time the log grows.
    #[must_use]
    pub fn follow(&self) -> watch::Receiver<u64> {
        self.grew.subscribe()
    }

    #[must_use]
    pub fn now(&self) -> Now {
        self.lock().glance.out()
    }

    /// What was said and waits for a turn to end with it.
    #[must_use]
    pub fn unanswered(&self) -> Vec<ItemId> {
        self.lock().glance.unanswered().to_vec()
    }

    /// The calls that have no result.
    #[must_use]
    pub fn running(&self) -> Vec<super::ids::CallId> {
        self.lock().glance.running().keys().cloned().collect()
    }

    #[must_use]
    pub fn is_waiting_for_a_wake(&self) -> bool {
        self.lock().glance.is_waiting_for_a_wake()
    }

    #[must_use]
    pub fn is_closed(&self) -> bool {
        self.lock().glance.is_closed()
    }

    #[must_use]
    pub const fn piles(&self) -> &Piles {
        &self.piles
    }

    #[must_use]
    pub const fn opened(&self) -> &Opened {
        &self.opened
    }

    #[must_use]
    pub const fn home(&self) -> &Home {
        &self.home
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use serde_json::json;

    use super::super::ask::{Stops, Want, allow};
    use super::super::block::Block;
    use super::super::event::Author;
    use super::super::log::testkit::opened;
    use super::*;

    fn journal() -> (tempfile::TempDir, Journal) {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path());
        drop(Writer::open(&home, opened("s")).unwrap());
        let journal = Journal::resume(&home, &"s".into()).unwrap();
        (dir, journal)
    }

    fn order(id: &str, what: What) -> Order {
        Order {
            id: id.into(),
            by: Author::Owner {
                at: "terminal".into(),
            },
            what,
        }
    }

    fn say(id: &str) -> Order {
        order(
            id,
            What::Say {
                content: vec![Block::text("go")],
            },
        )
    }

    #[test]
    fn a_prompt_sent_twice_is_said_once_also_after_a_restart() {
        let (dir, journal) = journal();
        assert_eq!(journal.take(&say("p")), Ok(Taken::New));
        assert_eq!(journal.take(&say("p")), Ok(Taken::Again));
        drop(journal);
        let journal = Journal::resume(&Home::at(dir.path()), &"s".into()).unwrap();
        assert_eq!(journal.take(&say("p")), Ok(Taken::Again));
        assert_eq!(journal.now().seq, 2);
    }

    #[test]
    fn a_turn_does_not_end_over_a_prompt_it_has_not_read() {
        let (_dir, journal) = journal();
        journal.take(&say("a")).unwrap();
        journal.take(&say("b")).unwrap();
        assert!(!journal.end(Some(2), TurnEnd::Done).unwrap(), "b is unread");
        assert!(journal.end(Some(3), TurnEnd::Done).unwrap());
        assert_eq!(journal.unanswered(), vec![]);
        assert_eq!(journal.now().seq, 4, "one end for both");
    }

    #[tokio::test]
    async fn the_first_answer_wins_and_the_second_is_told_so() {
        let (_dir, journal) = journal();
        let journal = Arc::new(journal);
        let ask = Ask {
            id: "q".into(),
            from: "s".into(),
            about: None,
            title: "which?".into(),
            why: vec![],
            want: Want::Text,
            recommended: None,
            undoable: false,
            stops: Stops::All,
            until_ms: None,
        };
        let asking = tokio::spawn({
            let journal = Arc::clone(&journal);
            async move { journal.ask(ask).await }
        });
        let mut grew = journal.follow();
        while journal.now().asks.is_empty() {
            grew.changed().await.unwrap();
        }
        let answer = |id: &str, value| {
            order(
                id,
                What::Answer {
                    ask: "q".into(),
                    value,
                },
            )
        };
        assert!(matches!(
            journal.take(&answer("1", allow(0))),
            Err(Refused::Invalid(_))
        ));
        assert_eq!(journal.take(&answer("2", json!("red"))), Ok(Taken::New));
        assert_eq!(
            journal.take(&answer("3", json!("blue"))),
            Err(Refused::Answered("q".into()))
        );
        assert_eq!(asking.await.unwrap().unwrap(), Some(json!("red")));
        assert_eq!(journal.take(&order("4", What::End)), Ok(Taken::New));
        assert_eq!(journal.take(&say("late")), Err(Refused::Over));
    }
}
