//! Which item is next, and when time alone changes something. It is worked out when somebody asks,
//! from the items, the children and the clock, so there is nothing to keep in order.

use super::state::State;
use super::{Item, List, Owner, Rank, Stage};

/// An item that could be begun rises by one for so much working time. A 5 that nobody takes is
/// first after an hour, whatever else has come.
const STEP_MS: u64 = 15 * 60_000;

/// The rank that waiting has given `item`.
pub(super) fn risen(item: &Item, total_ms: u64) -> Rank {
    item.add.rank.risen(item.waited.at(total_ms) / STEP_MS)
}

/// A list as it stands at one moment.
#[derive(Debug)]
pub struct Moment<'a> {
    pub(super) list: &'a List,
    pub(super) now_ms: u64,
    /// The session's clock.
    pub(super) total_ms: u64,
    /// How urgent each is by now: by waiting, and by what waits for it.
    ranks: Vec<Rank>,
    /// The open ones that somebody has made urgent, oldest first.
    pub(super) urgent: Vec<usize>,
}

impl List {
    /// Since when nothing has happened, as far as the log says; `None` while no turn is open.
    #[must_use]
    pub const fn quiet_since(&self) -> Option<u64> {
        if self.clock.is_running() {
            Some(self.clock.at_ms())
        } else {
            None
        }
    }

    #[must_use]
    pub fn at(&self, now_ms: u64) -> Moment<'_> {
        let total_ms = self.clock.total_ms() + self.clock.since(now_ms);
        let risen = |item: &Item| risen(item, total_ms);
        let urgent = self.items.iter().enumerate();
        let urgent = urgent.filter(|(_, item)| item.add.rank == Rank::URGENT && item.is_open());
        Moment {
            list: self,
            now_ms,
            total_ms,
            ranks: self.inherited(self.items.iter().map(risen).collect()),
            urgent: urgent.map(|(at, _)| at).collect(),
        }
    }

    /// `ranks`, where what an item needs is as urgent as the item. From the most urgent down, so
    /// that each is reached first by the most urgent that it serves.
    fn inherited(&self, mut ranks: Vec<Rank>) -> Vec<Rank> {
        if self.items.iter().all(|item| item.add.needs.is_empty()) {
            return ranks;
        }
        let mut order: Vec<(Rank, usize)> = ranks.iter().copied().zip(0..).collect();
        order.sort_unstable();
        let mut is_done = vec![false; self.items.len()];
        for (rank, start) in order {
            let mut next = vec![start];
            while let Some(at) = next.pop() {
                let was_done = is_done
                    .get_mut(at)
                    .is_none_or(|done| std::mem::replace(done, true));
                let Some(item) = self.items.get(at).filter(|i| i.is_open() && !was_done) else {
                    continue;
                };
                if let Some(one) = ranks.get_mut(at) {
                    *one = rank.min(*one);
                }
                next.extend(self.open_needs(item));
            }
        }
        ranks
    }

    /// Turn on the clocks that run from here on, and note what changed.
    pub(super) fn wind(&mut self) {
        let at_ms = self.clock.at_ms();
        let moment = self.at(at_ms);
        let total_ms = moment.total_ms;
        let mut in_hand: Vec<usize> = Vec::new();
        let at_work = self.children.iter().filter(|(_, child)| child.at_work);
        for owner in at_work
            .map(|(id, _)| Owner::Child(id.clone()))
            .chain([Owner::Here])
        {
            in_hand.extend(moment.in_hand(&owner));
        }
        let words: Vec<&'static str> = self.items.iter().map(|i| moment.state(i).word()).collect();
        for (at, (item, word)) in self.items.iter_mut().zip(words).enumerate() {
            item.spent.turn(in_hand.contains(&at), total_ms);
            item.waited.turn(word == Stage::New.word(), total_ms);
            if item.stands.0 != word {
                item.stands = (word.into(), at_ms);
            }
        }
    }
}

impl<'a> Moment<'a> {
    /// The rank that `item` has by now.
    #[must_use]
    pub fn rank(&self, item: &Item) -> Rank {
        let at = self.list.index.at.get(&item.id);
        let rank = at.and_then(|at| self.ranks.get(*at)).copied();
        rank.unwrap_or(item.add.rank)
    }

    /// Every item with its state: those that can be worked on in their order, then what is blocked,
    /// what waits for a decision or a look, and what is over.
    #[must_use]
    pub fn in_order(&self) -> Vec<(&'a Item, State)> {
        let items = self.list.items.iter();
        let mut all: Vec<_> = items
            .zip(&self.ranks)
            .zip(self.behind())
            .map(|((item, rank), behind)| (item, self.state(item), *rank, behind))
            .collect();
        all.sort_by_key(|(item, state, rank, behind)| {
            (
                item.stage.is_over() && *state != State::Orphaned,
                !state.is_ready(),
                *rank != Rank::URGENT,
                // What was begun is finished first: going back and forth costs both.
                item.stage != Stage::Going,
                *rank,
                item.spot.key(*behind),
            )
        });
        let all = all.into_iter();
        all.map(|(item, state, ..)| (item, state)).collect()
    }

    /// How many open items wait for each.
    pub(super) fn behind(&self) -> Vec<usize> {
        let items = &self.list.items;
        let mut behind = vec![0_usize; items.len()];
        let open = items.iter().filter(|item| item.is_open());
        for need in open.flat_map(|item| self.list.open_needs(item)) {
            if let Some(count) = behind.get_mut(need) {
                *count += 1;
            }
        }
        behind
    }

    /// What this session itself can work on, the first first.
    #[must_use]
    pub fn queue(&self) -> Vec<&'a Item> {
        let all = self.in_order().into_iter();
        all.filter(|(item, state)| item.owner == Owner::Here && state.is_ready())
            .map(|(item, _)| item)
            .collect()
    }

    /// An owner has one item in hand: the last that it began and can go on with.
    pub(super) fn in_hand(&self, owner: &Owner) -> Option<usize> {
        let going = self.list.items.iter().enumerate().filter(|(_, item)| {
            item.stage == Stage::Going && item.owner == *owner && self.state(item).is_ready()
        });
        going.max_by_key(|(_, item)| item.moved).map(|(at, _)| at)
    }
}
