//! What is worked out from events: a session's state, its open asks, its list. It is stored
//! nowhere, so it cannot disagree with what happened, and a reader that missed a stretch reads
//! on from where it was.

use std::collections::BTreeMap;

use serde::Serialize;

use super::ask::Ask;
use super::block::say_all;
use super::event::{
    Author, Body, Event, Fault, Later, Level, ListChange, Opened, Part, TurnEnd, calls,
};
use super::ids::{AskId, CallId, ItemId, SessionId};

/// Before the id of a child, in the key of the fact that says what became of it: its outcome while
/// it is at work, `false` once it was called off.
pub const CHILD: &str = "child.";

/// What a session is called, where its first prompt does not say it: a value that is set.
pub const TITLE: &str = "title";

/// The key of the fact that says how full the window is, in percent.
pub const ROOM: &str = "room";

/// Something read from a session, one event at a time.
pub trait Reading: Default {
    type Out;
    fn take(&mut self, event: &Event);
    fn out(&self) -> Self::Out;
}

/// `R` over a run of events.
#[must_use]
pub fn read<R: Reading>(events: &[Event]) -> R::Out {
    let mut reading = R::default();
    for event in events {
        reading.take(event);
    }
    reading.out()
}

/// The events that still count: a rewind takes back those from where it goes to, and taking back
/// the rewind brings them in again.
#[must_use]
pub fn live(events: &[Event]) -> Vec<&Event> {
    let mut stretches: Vec<&[Event]> = Vec::new();
    let mut rest = events;
    loop {
        let last = rest
            .iter()
            .enumerate()
            .rev()
            .find_map(|(at, event)| match event.body {
                Body::Rewound { to, .. } => Some((at, to)),
                _ => None,
            });
        let Some((at, to)) = last else {
            stretches.push(rest);
            break;
        };
        let (before, after) = rest.split_at(at);
        stretches.push(after);
        let kept = before.partition_point(|event| event.seq < to);
        rest = before.get(..kept).unwrap_or_default();
    }
    stretches.into_iter().rev().flatten().collect()
}

/// What a session is doing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum State {
    /// Nothing to do: it waits for a word from you.
    Idle,
    Working {
        /// The calls that are running.
        calls: Vec<String>,
    },
    /// It starts when the machine has a place for one more team.
    Queued {
        /// How many are to start before it.
        before: usize,
    },
    /// Everything stands still until an ask is answered.
    Waiting,
    Failed {
        fault: Fault,
    },
    Closed,
}

impl State {
    #[must_use]
    pub const fn word(&self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Working { .. } => "working",
            Self::Queued { .. } => "queued",
            Self::Waiting => "waiting",
            Self::Failed { .. } => "failed",
            Self::Closed => "closed",
        }
    }
}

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

/// A session at a glance: what its card on the deck shows.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Now {
    #[serde(flatten)]
    pub state: State,
    /// The first line of its first prompt.
    pub title: String,
    pub asks: Vec<Open>,
    pub open: usize,
    pub closed: usize,
    /// The open item that was touched last.
    pub item: Option<String>,
    /// What the team chose without you, newest last.
    pub assumed: Vec<Assumed>,
    /// The first line of its last reply.
    pub last: String,
    /// How full the model's window is, in percent, as far as the session has said.
    pub room: Option<u64>,
    /// When the next wake is due.
    pub wakes_ms: Option<u64>,
    /// How many of its children are at work.
    pub children: usize,
    /// The last sign of life.
    pub at_ms: u64,
    /// The last event read: where to go on.
    pub seq: u64,
}

/// Reads [`Now`].
#[derive(Debug, Default)]
pub struct Glance {
    opened: Option<Opened>,
    title: String,
    /// Said, and not yet part of a turn that ended.
    said: Vec<ItemId>,
    /// The event of the last thing said.
    said_at: u64,
    running: BTreeMap<CallId, String>,
    asks: BTreeMap<AskId, Open>,
    order: Vec<AskId>,
    assumed: Vec<Assumed>,
    last: String,
    room: Option<u64>,
    list: BTreeMap<ItemId, Item>,
    touched: Option<ItemId>,
    laters: BTreeMap<ItemId, Later>,
    /// The wakes that were said and whose turn has not ended, each with how late it came.
    woken: BTreeMap<ItemId, u64>,
    /// The children it has started, by what each is to bring about.
    children: BTreeMap<SessionId, Child>,
    fault: Option<Fault>,
    /// Its conversation is being folded up.
    folding: bool,
    closed: bool,
    at_ms: u64,
    seq: u64,
}

/// A session that this one has started.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Child {
    pub outcome: String,
    /// Its answer is still to come.
    pub at_work: bool,
}

/// An entry of a session's list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Item {
    pub text: String,
    pub question: bool,
    pub end: Option<ItemEnd>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemEnd {
    Closed { evidence: CallId, level: Level },
    Dropped { owner_words: String },
}

/// What a member's brief opens with, ahead of what is to come out of its work.
pub const OUTCOME: &str = "Outcome: ";

/// The last thing that a reply says in words.
fn last_words(parts: &[Part]) -> Option<&str> {
    parts.iter().rev().find_map(|part| match part {
        Part::Text { text } if !text.trim().is_empty() => Some(text.as_str()),
        _ => None,
    })
}

/// The title that a session is given, by a person or by the one it was moved from.
fn title_in(body: &Body) -> Option<String> {
    match body {
        Body::Set { values } => values.get(TITLE)?.as_str().map(title_of),
        Body::Told { key, value, .. } if key == super::handoff::SAID => {
            let title = value.get("title").and_then(serde_json::Value::as_str);
            Some(title.unwrap_or_default().to_owned())
        }
        _ => None,
    }
}

/// The first line, at most 80 characters of it.
fn title_of(text: &str) -> String {
    let line = text
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or_default();
    if line.chars().count() <= 80 {
        return line.to_owned();
    }
    let cut: String = line.chars().take(79).collect();
    format!("{}…", cut.trim_end())
}

impl Glance {
    /// Of a session's events, without those that a rewind took back.
    #[must_use]
    pub fn of<'a>(events: impl IntoIterator<Item = &'a Event>) -> Self {
        let mut glance = Self::default();
        for event in events {
            glance.take(event);
        }
        glance
    }

    /// The first line of its first prompt.
    #[must_use]
    pub fn title(&self) -> &str {
        &self.title
    }

    /// The session's list, in the order its items were added.
    #[must_use]
    pub fn list(&self) -> &BTreeMap<ItemId, Item> {
        &self.list
    }

    #[must_use]
    pub fn opened(&self) -> Option<&Opened> {
        self.opened.as_ref()
    }

    /// What was said and is not yet part of a turn that ended, oldest first.
    #[must_use]
    pub fn unanswered(&self) -> &[ItemId] {
        &self.said
    }

    /// Whether something was said after event `upto`.
    #[must_use]
    pub const fn said_after(&self, upto: u64) -> bool {
        self.said_at > upto
    }

    /// The calls that have no result yet.
    #[must_use]
    pub fn running(&self) -> &BTreeMap<CallId, String> {
        &self.running
    }

    #[must_use]
    pub fn ask(&self, id: &AskId) -> Option<&Ask> {
        self.asks.get(id).map(|open| &open.ask)
    }

    #[must_use]
    pub const fn is_closed(&self) -> bool {
        self.closed
    }

    /// The wakes still to come.
    #[must_use]
    pub fn laters(&self) -> &BTreeMap<ItemId, Later> {
        &self.laters
    }

    /// The wakes that have come and whose turn has not ended, each with how late it came.
    #[must_use]
    pub fn woken(&self) -> &BTreeMap<ItemId, u64> {
        &self.woken
    }

    /// The sessions that this one has started.
    #[must_use]
    pub fn children(&self) -> &BTreeMap<SessionId, Child> {
        &self.children
    }

    fn take_child(&mut self, id: SessionId, value: &serde_json::Value) {
        if let Some(outcome) = value.get("outcome").and_then(serde_json::Value::as_str) {
            let child = Child {
                outcome: outcome.to_owned(),
                at_work: true,
            };
            self.children.insert(id, child);
        } else if let Some(child) = self.children.get_mut(&id) {
            child.at_work = false;
        }
    }

    fn answered(&mut self, id: &AskId, value: &serde_json::Value, assumed: bool) {
        let open = self.asks.remove(id).map(|open| open.ask);
        self.order.retain(|o| o != id);
        let before = self.assumed.iter().position(|a| a.ask.id == *id);
        let before = before.map(|at| self.assumed.remove(at).ask);
        if assumed && let Some(ask) = open.or(before) {
            self.assumed.push(Assumed {
                ask,
                value: value.clone(),
            });
        }
    }

    #[must_use]
    pub const fn is_folding(&self) -> bool {
        self.folding
    }

    fn state(&self) -> State {
        if self.closed {
            return State::Closed;
        }
        if self
            .asks
            .values()
            .any(|a| a.stops == super::ask::Stops::All)
        {
            return State::Waiting;
        }
        if self.folding || !self.said.is_empty() {
            let folding = self.folding.then(|| "compact".to_owned());
            return State::Working {
                calls: self.running.values().cloned().chain(folding).collect(),
            };
        }
        match &self.fault {
            Some(fault) => State::Failed {
                fault: fault.clone(),
            },
            None => State::Idle,
        }
    }

    fn list_change(&mut self, id: &ItemId, change: &ListChange) {
        match change {
            ListChange::Add { text, question } => {
                self.list.entry(id.clone()).or_insert_with(|| Item {
                    text: text.clone(),
                    question: *question,
                    end: None,
                });
                self.touched = Some(id.clone());
            }
            ListChange::Close { evidence, level } => {
                if let Some(item) = self.list.get_mut(id) {
                    item.end = Some(ItemEnd::Closed {
                        evidence: evidence.clone(),
                        level: *level,
                    });
                }
            }
            ListChange::Drop { owner_words } => {
                if let Some(item) = self.list.get_mut(id) {
                    item.end = Some(ItemEnd::Dropped {
                        owner_words: owner_words.clone(),
                    });
                }
            }
        }
    }
}

impl Reading for Glance {
    type Out = Now;

    fn take(&mut self, event: &Event) {
        // An event read twice changes nothing.
        if event.seq <= self.seq {
            return;
        }
        self.seq = event.seq;
        self.at_ms = event.at_ms;
        if let Some(title) = title_in(&event.body) {
            self.title = title;
        }
        match &event.body {
            Body::Opened(opened) => self.opened = Some(opened.clone()),
            Body::Said { id, by, content } => {
                let member = self.opened.as_ref().is_some_and(|o| o.parent.is_some());
                if self.title.is_empty() && (member || matches!(by, Author::Owner { .. })) {
                    // A member's brief opens with what is to come out of it.
                    let said = say_all(content);
                    self.title = title_of(said.strip_prefix(OUTCOME).unwrap_or(&said));
                }
                self.fault = None;
                if let Some(later) = self.laters.remove(id) {
                    let late = event.at_ms.saturating_sub(later.due_ms);
                    self.woken.insert(id.clone(), late);
                }
                // What it asks is no answer: it is still at work.
                if let Author::Session { session } = by
                    && id.question_of(session).is_none()
                    && let Some(child) = self.children.get_mut(session)
                {
                    child.at_work = false;
                }
                self.said.push(id.clone());
                self.said_at = event.seq;
            }
            Body::Folding { off } => self.folding = !off,
            Body::Window { .. } => {
                self.room = None;
                self.folding = false;
            }
            Body::Folded { .. } => self.room = None,
            Body::Told { key, value, .. } if key == ROOM => self.room = value.as_u64(),
            Body::Told { key, value, .. } => {
                if let Some(id) = key.strip_prefix(CHILD) {
                    self.take_child(id.into(), value);
                }
            }
            Body::Replied { parts, .. } => {
                self.running
                    .extend(calls(parts).map(|c| (c.id.clone(), c.name.clone())));
                let last = std::mem::take(&mut self.last);
                self.last = last_words(parts).map_or(last, title_of);
            }
            Body::Ran { call, .. } => {
                self.running.remove(call);
            }
            Body::Asked(ask) => {
                let open = Open {
                    ask: ask.clone(),
                    at_ms: event.at_ms,
                    words: say_all(&ask.why),
                };
                if self.asks.insert(ask.id.clone(), open).is_none() {
                    self.order.push(ask.id.clone());
                }
            }
            Body::Answered {
                ask,
                value,
                assumed,
                ..
            } => self.answered(ask, value, *assumed),
            Body::Listed { item, change } => self.list_change(item, change),
            Body::Later(later) => {
                self.laters.insert(later.id.clone(), later.clone());
            }
            Body::Woke { later, .. } => {
                self.laters.remove(later);
                self.woken.remove(later);
            }
            Body::Ended { said, how } => {
                self.running.clear();
                self.said.retain(|id| !said.contains(id));
                self.fault = match how {
                    TurnEnd::Failed(fault) => Some(fault.clone()),
                    _ => None,
                };
            }
            Body::Closed => self.closed = true,
            _ => {}
        }
    }

    fn out(&self) -> Now {
        let open = self.list.values().filter(|i| i.end.is_none()).count();
        Now {
            state: self.state(),
            title: self.title.clone(),
            asks: self
                .order
                .iter()
                .filter_map(|id| self.asks.get(id).cloned())
                .collect(),
            open,
            closed: self
                .list
                .values()
                .filter(|i| matches!(i.end, Some(ItemEnd::Closed { .. })))
                .count(),
            item: self
                .touched
                .as_ref()
                .and_then(|id| self.list.get(id))
                .filter(|i| i.end.is_none())
                .or_else(|| self.list.values().find(|i| i.end.is_none()))
                .map(|i| i.text.clone()),
            assumed: self.assumed.clone(),
            last: self.last.clone(),
            room: self.room,
            wakes_ms: self.laters.values().map(|later| later.due_ms).min(),
            children: self.children.values().filter(|c| c.at_work).count(),
            at_ms: self.at_ms,
            seq: self.seq,
        }
    }
}

/// Who a session belongs to: the one a person talks to.
#[must_use]
pub fn root_of(opened: &Opened) -> &SessionId {
    &opened.root
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::session::ask::{Ask, Stops, Want};
    use crate::session::block::Block;
    use crate::session::event::{Call, RunEnd, Stop};
    use crate::session::log::testkit::opened;

    struct Log(Vec<Event>);

    impl Log {
        fn push(&mut self, body: Body) -> Now {
            let seq = self.0.len() as u64 + 1;
            self.0.push(Event {
                seq,
                at_ms: seq * 10,
                ms: None,
                body,
            });
            read::<Glance>(&self.0)
        }
    }

    fn said(id: &str, text: &str) -> Body {
        Body::Said {
            id: id.into(),
            by: Author::Owner {
                at: "terminal".into(),
            },
            content: vec![Block::text(text)],
        }
    }

    fn ended(id: &str, how: TurnEnd) -> Body {
        Body::Ended {
            said: vec![id.into()],
            how,
        }
    }

    fn asked(id: &str, stops: Stops) -> Body {
        Body::Asked(Ask {
            id: id.into(),
            from: "s".into(),
            about: None,
            title: "t".into(),
            why: vec![Block::text("It failed."), Block::text("Twice.")],
            want: Want::Text,
            recommended: None,
            undoable: false,
            stops,
            until_ms: None,
        })
    }

    fn answered(id: &str, assumed: bool) -> Body {
        Body::Answered {
            ask: id.into(),
            by: Author::Harness,
            value: json!("x"),
            assumed,
        }
    }

    #[test]
    fn a_child_that_asks_is_at_work_until_it_answers() {
        let child = SessionId::from("k");
        let by_child = |id: ItemId| Body::Said {
            id,
            by: Author::Session {
                session: child.clone(),
            },
            content: vec![Block::text("so")],
        };
        let mut log = Log(vec![]);
        log.push(Body::Opened(opened("s")));
        let started = log.push(Body::Told {
            key: format!("{CHILD}k"),
            value: json!({ "outcome": "known" }),
            text: String::new(),
            quoted: None,
        });
        assert_eq!(started.children, 1);
        let question = ItemId::of_question(&child, &"a1".into());
        assert_eq!(log.push(by_child(question)).children, 1);
        assert_eq!(log.push(by_child("k#9".into())).children, 0);
    }

    #[test]
    fn a_member_is_named_by_what_it_is_to_bring_and_a_lead_by_what_its_owner_said() {
        let told = |n: &str| Body::Said {
            id: n.into(),
            by: Author::Session {
                session: "lead".into(),
            },
            content: vec![Block::text(
                "Outcome: NOTES.md says it\nEvidence: read back",
            )],
        };
        let open = |parent: Option<&str>| {
            Body::Opened(Opened {
                parent: parent.map(Into::into),
                ..opened("s")
            })
        };
        let mut member = Log(vec![]);
        member.push(open(Some("lead")));
        assert_eq!(member.push(told("a")).title, "NOTES.md says it");
        let mut lead = Log(vec![]);
        lead.push(open(None));
        assert_eq!(lead.push(told("a")).title, "");
        assert_eq!(lead.push(said("b", "fix it")).title, "fix it");
    }

    #[test]
    fn a_conversation_that_is_folded_up_is_work_until_its_window_or_its_end() {
        let work = State::Working {
            calls: vec!["compact".into()],
        };
        for end in [
            Body::Folding { off: true },
            Body::Window {
                system: "a".into(),
                tools: "b".into(),
                carried: None,
                upto: 0,
            },
        ] {
            let mut log = Log(vec![]);
            assert_eq!(log.push(Body::Folding { off: false }).state, work);
            assert_eq!(log.push(end).state, State::Idle);
        }
    }

    #[test]
    fn a_turn_is_working_until_it_ends_and_names_its_running_calls() {
        let mut log = Log(vec![]);
        let now = log.push(said("p1", "\n  fix the test\nplease"));
        assert_eq!(now.state, State::Working { calls: vec![] });
        assert_eq!(now.title, "fix the test");
        let now = log.push(Body::Replied {
            id: "r".into(),
            upto: 1,
            parts: vec![Part::Call(Call {
                id: "c".into(),
                name: "shell".into(),
                input: json!({}),
            })],
            stop: Stop::Calls,
            request: None,
            kept: None,
        });
        assert_eq!(
            now.state,
            State::Working {
                calls: vec!["shell".into()]
            }
        );
        let now = log.push(Body::Ran {
            call: "c".into(),
            how: RunEnd::Ok,
            shown: vec![],
            full: None,
            touched: vec![],
        });
        assert_eq!(now.state, State::Working { calls: vec![] });
        assert_eq!(log.push(ended("p1", TurnEnd::Done)).state, State::Idle);
        let fault = Fault::new("no account has room");
        log.push(said("p2", "go on"));
        assert_eq!(
            log.push(ended("p2", TurnEnd::Failed(fault.clone()))).state,
            State::Failed { fault }
        );
        assert_eq!(log.push(Body::Closed).state, State::Closed);
    }

    #[test]
    fn only_an_ask_that_stops_everything_is_waiting() {
        let mut log = Log(vec![]);
        log.push(said("p", "go"));
        let now = log.push(asked("a", Stops::Item("i".into())));
        assert!(matches!(now.state, State::Working { .. }));
        assert_eq!(now.asks.len(), 1);
        assert_eq!(now.asks[0].words, "It failed.\nTwice.");
        assert_eq!(log.push(asked("b", Stops::All)).state, State::Waiting);
        let now = log.push(answered("b", false));
        assert!(matches!(now.state, State::Working { .. }));
        let now = log.push(answered("a", true));
        assert_eq!((now.asks.len(), now.assumed.len()), (0, 1));
        // Overturned: it is your answer now.
        assert_eq!(log.push(answered("a", false)).assumed, vec![]);
    }

    #[test]
    fn an_event_read_twice_counts_once() {
        let mut log = Log(vec![]);
        log.push(said("p", "go"));
        log.push(asked("a", Stops::All));
        let twice: Vec<Event> = log.0.iter().chain(log.0.iter()).cloned().collect();
        assert_eq!(read::<Glance>(&twice), read::<Glance>(&log.0));
    }

    #[test]
    fn a_rewind_takes_back_what_followed_and_can_be_taken_back_itself() {
        let event = |seq, body| Event {
            seq,
            at_ms: seq,
            ms: None,
            body,
        };
        let back = |to| Body::Rewound {
            to,
            touched: vec![],
            left: vec![],
        };
        let seqs = |events: &[Event]| -> Vec<u64> { live(events).iter().map(|e| e.seq).collect() };
        let mut events: Vec<Event> = (1..=5).map(|n| event(n, Body::Closed)).collect();
        assert_eq!(seqs(&events), [1, 2, 3, 4, 5]);
        events.push(event(6, back(3)));
        events.push(event(7, Body::Closed));
        assert_eq!(seqs(&events), [1, 2, 6, 7]);
        events.push(event(8, back(6)));
        assert_eq!(seqs(&events), [1, 2, 3, 4, 5, 8]);
        events.push(event(9, back(2)));
        assert_eq!(seqs(&events), [1, 9]);
    }
}
