//! The list, one event at a time.

use serde_json::Value;

use super::item::{Item, Owner, news_of};
use super::{Added, Child, List, ListChange, Notice, Stage};
use crate::session::ask::Stops;
use crate::session::event::{Author, Body, Event, Listed};
use crate::session::ids::SessionId;
use crate::session::reading::CHILD;

/// `a`, `b`, up to `z`, then `ba`.
fn letters(mut n: usize) -> String {
    let mut out = String::new();
    loop {
        let letter = u8::try_from(n % 26).unwrap_or_default() + b'a';
        out.insert(0, char::from(letter));
        n /= 26;
        if n == 0 {
            return out;
        }
    }
}

impl List {
    /// A turn has ended; with nothing left open, the next thing that is asked is a new problem.
    fn ends(&mut self, seq: u64) {
        self.marks.ended = seq;
        if !self.items.iter().any(Item::is_open) {
            self.marks.settled = seq;
        }
    }

    /// Read one event; `is_open`: whether a turn is open after it.
    pub fn take(&mut self, event: &Event, is_open: bool) {
        self.clock.take(event);
        self.clock.runs(is_open);
        match &event.body {
            Body::Opened(opened) => self.parent.clone_from(&opened.parent),
            Body::Told { key, value, .. } => {
                let Some(id) = key.strip_prefix(CHILD) else {
                    return;
                };
                self.take_child(id.into(), value);
            }
            // What a child asks is no answer: it is still at work.
            Body::Said {
                id,
                by: Author::Session { session },
                ..
            } if id.question_of(session).is_none() => {
                if let Some(child) = self.children.get_mut(session) {
                    child.at_work = false;
                }
            }
            Body::Asked(ask) => {
                if let Stops::Item(item) = &ask.stops {
                    self.asked.push((item.clone(), ask.id.clone()));
                }
            }
            Body::Answered { ask, .. } => self.asked.retain(|(_, open)| open != ask),
            Body::Listed(listed) => self.take_change(event, listed),
            Body::Replied { .. } | Body::Ran { .. } => {
                if !self.moves(&Owner::Here) {
                    return;
                }
            }
            Body::Ended { .. } => self.ends(event.seq),
            Body::Said { .. } => {}
            _ => return,
        }
        self.wind();
    }

    fn take_child(&mut self, id: SessionId, value: &Value) {
        let outcome = value.get("outcome").and_then(Value::as_str);
        if let Some(outcome) = outcome {
            let name = letters(self.children.len());
            let child = self.children.entry(id).or_insert_with(|| Child {
                name,
                outcome: String::new(),
                paths: Vec::new(),
                at_work: true,
            });
            if let Some(paths) = value.get("paths").and_then(Value::as_array) {
                let paths = paths.iter().filter_map(Value::as_str);
                child.paths = paths.map(str::to_owned).collect();
            }
            outcome.clone_into(&mut child.outcome);
            child.at_work = true;
        } else if let Some(child) = self.children.get_mut(&id) {
            child.at_work = false;
        }
    }

    fn take_change(&mut self, event: &Event, listed: &Listed) {
        self.marks.seq = event.seq;
        let owner = self.owner_of(&listed.item);
        if let Some(heard) = listed.heard {
            self.heard.insert(self.name_of(&owner).to_owned(), heard);
        }
        self.moves(&owner);
        if let ListChange::Add(add) = &listed.change {
            self.add(event, listed, owner, add);
            return;
        }
        let Some(at) = self.index.at.get(&listed.item).copied() else {
            return;
        };
        let is_from_above = self.is_from_above(&owner, listed.by.as_ref());
        let total_ms = self.clock.total_ms();
        if let Some(item) = self.items.get_mut(at)
            && let Some(stage) = item.after(listed)
        {
            if stage != item.stage {
                if item.stage == Stage::Errored {
                    item.attempt = 1;
                }
                item.stage = stage;
                item.notice = None;
                item.moved = event.seq;
            }
            item.tries += u32::from(listed.change == ListChange::Start);
            if listed.change.begins() {
                item.before_ms = item.spent.at(total_ms);
                item.begun = event.seq;
            }
            item.judge(listed);
            item.news = item.news.max(news_of(event, listed));
            item.apply(&listed.change, is_from_above);
            item.take_status(event, listed, total_ms);
            if stage == Stage::Going {
                self.marks.touched = Some(at);
            }
        }
    }

    /// Whoever says or does something is not idle; whether it was.
    fn moves(&mut self, owner: &Owner) -> bool {
        let idle = |item: &&mut Item| {
            item.owner == *owner && matches!(item.notice, Some(Notice::Idle { .. }))
        };
        let mut was_idle = false;
        for item in self.items.iter_mut().filter(idle) {
            item.notice = None;
            was_idle = true;
        }
        was_idle
    }

    fn add(&mut self, event: &Event, listed: &Listed, owner: Owner, add: &Added) {
        if self.index.at.contains_key(&listed.item) {
            return;
        }
        let at = self.items.len();
        let own = listed.item.number().filter(|_| owner == Owner::Here);
        self.marks.numbered = self.marks.numbered.max(own.unwrap_or_default());
        let is_for_all = self.is_from_above(&owner, listed.by.as_ref());
        let item = Item::new(event, listed, owner, add, is_for_all);
        self.index.add(at, &item);
        self.items.push(item);
        self.marks.touched = Some(at);
    }
}
