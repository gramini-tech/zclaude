//! How an item stands at a moment: its stage, unless something else is to be said first. What is
//! blocked, late, idle or nobody's is worked out when somebody asks, so it cannot be out of date.

use super::{Item, LEAD, List, Moment, Notice, Owner, Rank, Stage};
use crate::session::ids::{AskId, ItemId};

/// What stops an item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Why {
    /// Another has to be verified first.
    Needs(ItemId),
    /// A question is open.
    Asked(AskId),
    /// Something urgent comes before everything.
    Urgent(ItemId),
    /// What was said to be in the way.
    Held(String),
}

impl std::fmt::Display for Why {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Needs(item) => write!(f, "needs {item}"),
            Self::Asked(_) => f.write_str("waits for an answer"),
            Self::Urgent(item) => write!(f, "{item} is urgent"),
            Self::Held(why) => f.write_str(why),
        }
    }
}

/// How an item stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    /// It is in this stage and nothing else is to be said.
    Is(Stage),
    Blocked(Vec<Why>),
    /// It takes longer than it was given.
    TimedOut,
    /// Nothing has moved for a while; with what it waits for, where it could not go on.
    Idle(Vec<Why>),
    /// Nobody works on it.
    Orphaned,
}

impl State {
    #[must_use]
    pub const fn word(&self) -> &'static str {
        match self {
            Self::Is(stage) => stage.word(),
            Self::Blocked(_) => "blocked",
            Self::TimedOut => "timed out",
            Self::Idle(_) => "idle",
            Self::Orphaned => "orphaned",
        }
    }

    /// Whether its owner can work on it.
    #[must_use]
    pub const fn is_ready(&self) -> bool {
        match self {
            Self::Is(Stage::New | Stage::Going) | Self::TimedOut => true,
            Self::Idle(why) => why.is_empty(),
            _ => false,
        }
    }
}

impl List {
    /// Whether a child has left it, or has given it back, and nobody else has it.
    pub(super) fn is_nobodys(&self, item: &Item) -> bool {
        let Owner::Child(id) = &item.owner else {
            return false;
        };
        if self.index.heirs.contains_key(&item.id) {
            return false;
        }
        match item.stage {
            Stage::New | Stage::Going => self.children.get(id).is_some_and(|c| !c.at_work),
            Stage::Given => item.end.as_deref() == Some(LEAD),
            _ => false,
        }
    }

    /// The item that `id` has become: whoever goes on with it stands for it.
    pub(super) fn now_of(&self, id: &ItemId) -> Option<usize> {
        let mut at = *self.index.at.get(id)?;
        for _ in 0..self.items.len() {
            let item = self.items.get(at)?;
            match self.index.heirs.get(&item.id) {
                Some(next) if item.stage == Stage::Given => at = *next,
                _ => break,
            }
        }
        Some(at)
    }

    fn stage_of(&self, id: &ItemId) -> Option<Stage> {
        let at = self.now_of(id)?;
        self.items.get(at).map(|item| item.stage)
    }

    /// The first item that `item` waits for.
    #[must_use]
    pub fn waits_for<'a>(&'a self, item: &'a Item) -> Option<&'a ItemId> {
        let at = self.open_needs(item).next()?;
        self.items.get(at).map(|need| &need.id)
    }

    /// The items that `item` waits for and that are not over.
    pub(super) fn open_needs<'a>(&'a self, item: &'a Item) -> impl Iterator<Item = usize> + 'a {
        let needs = item.add.needs.iter().filter_map(|need| self.now_of(need));
        needs.filter(|at| self.items.get(*at).is_some_and(Item::is_open))
    }
}

impl Moment<'_> {
    /// How `item` stands now.
    #[must_use]
    pub fn state(&self, item: &Item) -> State {
        if self.list.is_nobodys(item) {
            return State::Orphaned;
        }
        if !matches!(item.stage, Stage::New | Stage::Going) {
            return State::Is(item.stage);
        }
        let why = self.stopped_by(item);
        let is_idle = matches!(item.notice, Some(Notice::Idle { .. }));
        if !why.is_empty() {
            return if is_idle {
                State::Idle(why)
            } else {
                State::Blocked(why)
            };
        }
        if item.stage == Stage::New && !is_idle {
            return State::Is(Stage::New);
        }
        let is_late = match (&item.owner, item.notice) {
            (Owner::Here, _) => self.tried_ms(item) >= item.within_ms(),
            // Its own session knows its hours.
            (_, Some(Notice::Late { spent_ms })) => spent_ms >= item.within_ms(),
            _ => false,
        };
        match () {
            () if is_late => State::TimedOut,
            () if is_idle => State::Idle(why),
            () => State::Is(Stage::Going),
        }
    }

    pub(super) fn stopped_by(&self, item: &Item) -> Vec<Why> {
        // One that is not known here yet is not done yet.
        let is_met = |need: &&ItemId| self.list.stage_of(need) == Some(Stage::Verified);
        let needs = item.add.needs.iter().filter(|need| !is_met(need));
        let mut why: Vec<Why> = needs.cloned().map(Why::Needs).collect();
        let asked = self.list.asked.iter().filter(|(of, _)| *of == item.id);
        why.extend(asked.map(|(_, ask)| Why::Asked(ask.clone())));
        let held = item.hold.as_ref();
        let held = held.filter(|hold| hold.until_ms.is_none_or(|until| until > self.now_ms));
        why.extend(held.map(|hold| Why::Held(hold.why.clone())));
        if self.rank(item) != Rank::URGENT
            && let Some(urgent) = self.urgent_for(item)
        {
            why.push(Why::Urgent(urgent.id.clone()));
        }
        why
    }

    fn urgent_for(&self, item: &Item) -> Option<&Item> {
        let mut urgent = self.urgent.iter().filter_map(|at| self.list.items.get(*at));
        urgent.find(|one| one.is_for_all || one.owner == item.owner)
    }

    /// The urgent item that stops everybody, if there is one.
    #[must_use]
    pub fn emergency(&self) -> Option<&Item> {
        let mut urgent = self.urgent.iter().filter_map(|at| self.list.items.get(*at));
        urgent.find(|one| one.is_for_all)
    }

    /// What is blocked by something that nobody will free: an item that was cancelled, or a circle.
    #[must_use]
    pub fn stuck(&self) -> Vec<&Item> {
        let is_gone = |need: &ItemId| self.list.stage_of(need) == Some(Stage::Cancelled);
        let open = self.list.items.iter().filter(|item| item.is_open());
        open.filter(|item| {
            let needs = &item.add.needs;
            needs.iter().any(is_gone) || self.list.circle(&item.id, needs).is_some()
        })
        .collect()
    }
}
