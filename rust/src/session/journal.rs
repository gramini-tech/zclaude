//! The one log of a session that is at work, shared by everything in its worker: the harness
//! writes what happens, orders become events here, and whoever follows is told that it grew.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Mutex, MutexGuard, PoisonError};

use serde_json::Value;
use tokio::sync::watch;

use super::ask::{Ask, Stops, Want, deny};
use super::block::Block;
use super::event::{Author, Body, Event, Later, Opened, TurnEnd};
use super::ids::{AskId, ItemId, SessionId};
use super::log::{LogError, Writer};
use super::order::{Order, Refused, What};
use super::pile::{INLINE_MAX, Piles};
use super::reading::{Glance, Item, Now, Reading as _, live};
use crate::harness::Place;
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
    /// Every ask, so that an answer the team assumed can be changed.
    asked: HashMap<AskId, Ask>,
    /// What it assumed for those that nobody has answered yet.
    assumed: HashMap<AskId, Value>,
}

impl Inner {
    fn knows(&self, id: &str) -> bool {
        self.items.contains(&ItemId(id.into())) || self.asked.contains_key(&AskId(id.into()))
    }

    fn note(&mut self, event: &Event) {
        match &event.body {
            Body::Said { id, .. } | Body::Shown { id, .. } => {
                self.items.insert(id.clone());
            }
            Body::Asked(ask) => {
                self.asked.insert(ask.id.clone(), ask.clone());
            }
            Body::Answered {
                ask,
                value,
                assumed,
                ..
            } => {
                self.answered.insert(ask.clone());
                if *assumed {
                    self.assumed.insert(ask.clone(), value.clone());
                } else {
                    self.assumed.remove(ask);
                }
            }
            _ => {}
        }
        self.glance.take(event);
    }

    fn append(&mut self, body: Body, ms: Option<u64>) -> Result<Event, LogError> {
        let event = self.log.append_timed(body, ms)?;
        self.took(event)
    }

    fn took(&mut self, event: Event) -> Result<Event, LogError> {
        self.note(&event);
        if matches!(event.body, Body::Rewound { .. }) {
            self.glance = Glance::of(live(&self.log.read()?));
        }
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
            asked: HashMap::new(),
            assumed: HashMap::new(),
            log,
        };
        let events = inner.log.read()?;
        for event in &events {
            inner.note(event);
        }
        inner.glance = Glance::of(live(&events));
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

    /// Append what another program's record says happened at `at_ms`.
    pub fn append_at(&self, at_ms: u64, body: Body) -> Result<Event, LogError> {
        let mut inner = self.lock();
        let event = inner.log.append_at(at_ms, body, None)?;
        let event = inner.took(event)?;
        drop(inner);
        self.grew.send_replace(event.seq);
        Ok(event)
    }

    /// See [`Writer::sits_in`].
    pub fn sits_in(&self, place: Place) -> Result<(), LogError> {
        self.lock().log.sits_in(place)
    }

    /// See [`Writer::is_wanted`].
    #[must_use]
    pub fn is_wanted(&self) -> bool {
        self.lock().log.is_wanted()
    }

    /// End the turn, unless something was said that it has not read (after event `upto`): then
    /// nothing is written, and the turn goes on. One step, so that no prompt falls in between.
    pub fn end(&self, upto: Option<u64>, how: TurnEnd) -> Result<bool, LogError> {
        self.end_at(None, upto, how)
    }

    /// The same for a turn that was over at `at_ms`.
    pub fn end_at(
        &self,
        at_ms: Option<u64>,
        upto: Option<u64>,
        how: TurnEnd,
    ) -> Result<bool, LogError> {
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
        let at_ms = at_ms.unwrap_or_else(|| crate::model::time::now_ms().unsigned_abs());
        let event = inner
            .log
            .append_at(at_ms, Body::Ended { said, how }, None)?;
        let event = inner.took(event)?;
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
                let content = content.iter().map(|b| self.short(b)).collect();
                Body::Said {
                    id,
                    by: order.by.clone(),
                    content,
                }
            }
            What::Answer { ask, value } => {
                let assumed = inner.assumed.get(ask).cloned();
                let open = match (&assumed, inner.asked.get(ask)) {
                    (_, None) => return Err(Refused::NoAsk(ask.clone())),
                    (None, Some(_)) if inner.answered.contains(ask) => {
                        return Err(Refused::Answered(ask.clone()));
                    }
                    (_, Some(open)) => open.clone(),
                };
                open.check(value).map_err(Refused::Invalid)?;
                let answered = Body::Answered {
                    ask: ask.clone(),
                    by: order.by.clone(),
                    value: open.loggable(value),
                    assumed: false,
                };
                // Leave that nothing waits for is no news to the model.
                let is_leave = matches!(open.want, Want::Permit { .. });
                if (open.stops == Stops::All && assumed.is_none()) || is_leave {
                    answered
                } else {
                    // The team went on: it reads this like anything else that is said to it.
                    let words = late(&open, value, assumed.as_ref());
                    inner.append(answered, None).map_err(unwritten)?;
                    if assumed.as_ref() == Some(value) {
                        return Ok(Taken::New);
                    }
                    Body::Said {
                        id: ItemId::of_answer(ask),
                        by: order.by.clone(),
                        content: vec![Block::text(words)],
                    }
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
        let event = inner.append(body, None).map_err(unwritten)?;
        drop(inner);
        self.grew.send_replace(event.seq);
        Ok(Taken::New)
    }

    /// Text that is too long for a line of the log: its start, and the number of all of it.
    fn short(&self, block: &Block) -> Block {
        let Block::Text { text } = block else {
            return block.clone();
        };
        if text.len() <= INLINE_MAX {
            return block.clone();
        }
        match self.piles.keep(text.as_bytes()) {
            Ok(pile) => {
                let mut cut = INLINE_MAX / 8;
                while !text.is_char_boundary(cut) {
                    cut -= 1;
                }
                Block::text(format!(
                    "{}\n[pasted, {} bytes; all of it is #{pile}]",
                    text.get(..cut).unwrap_or_default(),
                    text.len()
                ))
            }
            // Better a long line than a lost word.
            Err(_) => block.clone(),
        }
    }

    /// Every event so far, also those that a rewind took back.
    pub fn events(&self) -> Result<Vec<Event>, LogError> {
        self.lock().log.read()
    }

    /// Whether something with this id was said, shown or asked already, answered or not.
    #[must_use]
    pub fn knows(&self, id: &str) -> bool {
        self.lock().knows(id)
    }

    /// Close an ask that nobody waits for any more.
    pub fn void(&self, id: &AskId) -> Result<(), LogError> {
        let mut inner = self.lock();
        let Some(ask) = inner.glance.ask(id) else {
            return Ok(());
        };
        let value = match ask.want {
            Want::Permit { .. } => deny("Nobody waits for this any more."),
            _ => Value::Null,
        };
        let event = inner.append(
            Body::Answered {
                ask: id.clone(),
                by: Author::Harness,
                value,
                assumed: false,
            },
            None,
        )?;
        drop(inner);
        self.grew.send_replace(event.seq);
        Ok(())
    }

    /// Close every ask that a harness waited for. Those that stop only a part of the work stay:
    /// their answer is read whenever it comes.
    pub fn void_all(&self) -> Result<(), LogError> {
        self.void_all_but(None)
    }

    /// The same, but the one that somebody goes on waiting for.
    pub fn void_all_but(&self, kept: Option<&AskId>) -> Result<(), LogError> {
        let asks = self.now().asks;
        let waited = asks.iter().filter(|a| a.stops == Stops::All);
        for ask in waited.filter(|a| Some(&a.id) != kept) {
            self.void(&ask.id)?;
        }
        Ok(())
    }

    /// Ask, and get the answer when it comes (`None`: the ask is gone without one).
    pub async fn ask(&self, ask: Ask) -> Result<Option<Value>, LogError> {
        let id = ask.id.clone();
        let asked = self.append(Body::Asked(ask))?.seq;
        self.answer_to(&id, asked).await
    }

    /// The answer to an ask that is open or was, made at event `asked` or after it.
    pub async fn answer_to(&self, id: &AskId, asked: u64) -> Result<Option<Value>, LogError> {
        let mut grew = self.grew.subscribe();
        loop {
            if self.lock().glance.ask(id).is_none() {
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
                Body::Answered { ask, value, .. } if ask == *id => Some(value),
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

    #[must_use]
    pub fn is_folding(&self) -> bool {
        self.lock().glance.is_folding()
    }

    /// The calls that have no result.
    #[must_use]
    pub fn running(&self) -> Vec<super::ids::CallId> {
        self.lock().glance.running().keys().cloned().collect()
    }

    /// What was asked for, and how each piece ended.
    #[must_use]
    pub fn list(&self) -> BTreeMap<ItemId, Item> {
        self.lock().glance.list().clone()
    }

    #[must_use]
    pub fn is_waiting_for_a_wake(&self) -> bool {
        !self.lock().glance.laters().is_empty()
    }

    /// The sessions it has started whose answer is still to come.
    #[must_use]
    pub fn children_at_work(&self) -> Vec<SessionId> {
        let inner = self.lock();
        let children = inner.glance.children().iter();
        let at_work = children.filter(|(_, child)| child.at_work);
        at_work.map(|(id, _)| id.clone()).collect()
    }

    /// Whether it has started `child`, whatever became of that since.
    #[must_use]
    pub fn has_child(&self, child: &SessionId) -> bool {
        self.lock().glance.children().contains_key(child)
    }

    /// Whether something was said after event `seq` that no turn has ended with.
    #[must_use]
    pub fn said_after(&self, seq: u64) -> bool {
        self.lock().glance.said_after(seq)
    }

    /// The wakes still to come.
    #[must_use]
    pub fn laters(&self) -> Vec<Later> {
        self.lock().glance.laters().values().cloned().collect()
    }

    /// The wakes whose turn has not ended, each with how late it came.
    #[must_use]
    pub fn woken(&self) -> BTreeMap<ItemId, u64> {
        self.lock().glance.woken().clone()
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

#[allow(clippy::needless_pass_by_value)] // for `map_err`
fn unwritten(error: LogError) -> Refused {
    Refused::Invalid(format!("it could not be written: {error}"))
}

/// An answer to a team that did not wait for it.
fn late(ask: &Ask, value: &Value, assumed: Option<&Value>) -> String {
    let answer = ask.say(value);
    match assumed {
        Some(assumed) => format!(
            "You asked: {}\nYou went on with: {}\nMy answer is: {answer}\nChange what depends on it.",
            ask.title,
            ask.say(assumed)
        ),
        None => format!("You asked: {}\nMy answer is: {answer}", ask.title),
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
