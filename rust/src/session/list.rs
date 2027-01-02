//! What a session has to do, and how it stands. A session that leads others has their lists in its
//! own log too, as they told them, so its master list is read from one log like everything else.
//! An item's stage is what was said of it; whether it is blocked, late, idle or nobody's follows
//! from the other items, the children and the time, and is stored nowhere.

use std::collections::{BTreeMap, HashMap};

use serde::{Deserialize, Serialize};

use super::ids::{AskId, CallId, ItemId, SessionId};

pub use self::change::{Added, Changed, Failure, Hold, How, ListChange, Notice, Rank, Stage};
pub use self::clock::{AWAY, Clock};
pub use self::item::{Item, Owner};
pub use self::limits::{limits, words};
pub use self::may::{Refusal, Who, against};
pub use self::names::{down, up};
pub use self::order::Moment;
pub use self::place::Place;
pub use self::product::{PARTS, missing};
pub use self::say::{Row, Step, history, said_of};
pub use self::state::{State, Why};
pub use self::status::{Status, short};

mod answers;
mod asked;
mod blocks;
mod calls;
mod change;
mod circle;
mod clock;
mod idle;
mod item;
mod limits;
mod may;
mod names;
mod order;
mod place;
mod product;
pub mod saved;
mod say;
mod state;
mod status;
mod take;

/// Whoever leads, as a child gives an item back to it, and in front of the lead's own items where a
/// child has them on its list.
pub const LEAD: &str = "lead";
/// What an item may take when nobody has said it. Of 344 that were recorded, 95 in 100 took less.
pub const WITHIN_MIN: u32 = 30;

/// A session that this one has started.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Child {
    /// A letter, by which it and its items are called here.
    pub name: String,
    pub outcome: String,
    /// What it may change; none for one that only looks.
    pub paths: Vec<String>,
    /// Its answer is still to come.
    pub at_work: bool,
    /// The call that gave it its work.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call: Option<CallId>,
}

/// What a session and those it has started have to do, one event at a time.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct List {
    items: Vec<Item>,
    #[serde(skip)]
    index: Index,
    children: BTreeMap<SessionId, Child>,
    parent: Option<SessionId>,
    /// The items that an open question stops.
    asked: Vec<(ItemId, AskId)>,
    clock: Clock,
    /// The last event heard of each child's log, and of the lead's.
    heard: BTreeMap<String, u64>,
    marks: Marks,
}

/// The places that matter in the list and in the log.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Marks {
    /// The item that was added or begun last.
    touched: Option<usize>,
    /// The highest number given to an item of its own.
    numbered: u64,
    /// The last event that said something of an item.
    seq: u64,
    /// The end of the last turn.
    ended: u64,
    /// The end of the last one that left nothing open: what is asked after it is another problem.
    settled: u64,
}

/// Where to find the items by their names.
#[derive(Debug, Default)]
struct Index {
    at: HashMap<ItemId, usize>,
    /// The item that goes on with another, by that other's id.
    heirs: HashMap<ItemId, usize>,
}

impl Index {
    fn add(&mut self, at: usize, item: &Item) {
        self.at.insert(item.id.clone(), at);
        let from = item.add.from.iter().cloned();
        self.heirs.extend(from.map(|from| (from, at)));
    }
}

impl List {
    /// The event with which the last turn ended.
    #[must_use]
    pub const fn ended(&self) -> u64 {
        self.marks.ended
    }

    #[must_use]
    pub fn items(&self) -> &[Item] {
        &self.items
    }

    #[must_use]
    pub fn get(&self, id: &ItemId) -> Option<&Item> {
        self.items.get(*self.index.at.get(id)?)
    }

    /// The item that `id` is by now, whoever goes on with it.
    #[must_use]
    pub fn now(&self, id: &ItemId) -> Option<&Item> {
        self.items.get(self.now_of(id)?)
    }

    /// Who goes on with `id`, if anybody does.
    #[must_use]
    pub fn heir(&self, id: &ItemId) -> Option<&Item> {
        self.items.get(*self.index.heirs.get(id)?)
    }

    /// What the next item of its own is called. No number is given twice.
    #[must_use]
    pub fn next_id(&self) -> ItemId {
        ItemId(format!("i{}", self.marks.numbered + 1))
    }

    /// How often the item has changed hands on its way to `id`.
    #[must_use]
    pub fn hands(&self, id: &ItemId) -> usize {
        let before = |item: &&Item| item.add.from.as_ref().and_then(|from| self.get(from));
        let all = std::iter::successors(self.get(id), before);
        // Each came from one that was there before it, so this has an end.
        all.take(self.items.len()).count().saturating_sub(1)
    }

    /// The last event that said something of an item.
    #[must_use]
    pub const fn seq(&self) -> u64 {
        self.marks.seq
    }

    /// The item that was added or begun last, or the first that is open.
    #[must_use]
    pub fn in_hand(&self) -> Option<&Item> {
        let touched = self.marks.touched.and_then(|at| self.items.get(at));
        touched
            .filter(|item| item.is_open())
            .or_else(|| self.items.iter().find(|item| item.is_open()))
    }
}

#[cfg(test)]
mod tests;
