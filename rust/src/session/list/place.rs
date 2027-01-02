//! Where an item stands among those of its rank: in the order they were added, until somebody puts one
//! before another.

use serde::{Deserialize, Serialize};

use super::item::Tally;
use super::may::Refusal;
use super::order::risen;
use super::{Changed, Item, List, ListChange, Moment, Rank};
use crate::session::ids::ItemId;

/// Where somebody puts an item. In JSON the name of the item that it comes before, or `last`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(from = "String")]
pub enum Place {
    Before(ItemId),
    Last,
}

const LAST: &str = "last";

impl From<String> for Place {
    fn from(text: String) -> Self {
        if text == LAST {
            Self::Last
        } else {
            Self::Before(ItemId(text))
        }
    }
}

impl Serialize for Place {
    fn serialize<S: serde::Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
        to.serialize_str(match self {
            Self::Before(id) => id.as_str(),
            Self::Last => LAST,
        })
    }
}

impl Place {
    pub(super) fn renamed(self, name: impl Fn(&ItemId) -> ItemId) -> Self {
        match self {
            Self::Before(id) => Self::Before(name(&id)),
            Self::Last => Self::Last,
        }
    }

    pub(super) fn say(&self) -> String {
        match self {
            Self::Before(id) => format!("comes before {id}"),
            Self::Last => "comes last".to_owned(),
        }
    }
}

/// What decides between two items of one rank.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Spot {
    /// When it was added, and where among those that stand with it there.
    at: (u64, i64),
    /// It counts as if so many waited for it: as many as for the one that it was put beside.
    ahead: Option<usize>,
}

impl Spot {
    pub(super) const fn added(at_ms: u64) -> Self {
        Self {
            at: (at_ms, 0),
            ahead: None,
        }
    }

    /// The most wanted first, `behind` being how many wait for it.
    pub(super) fn key(self, behind: usize) -> (std::cmp::Reverse<usize>, (u64, i64)) {
        (std::cmp::Reverse(self.ahead.unwrap_or(behind)), self.at)
    }

    /// The one right before it, or right after it.
    const fn beside(self, is_before: bool, behind: usize) -> Self {
        let step = if is_before { -1 } else { 1 };
        let ahead = match self.ahead {
            Some(ahead) => ahead,
            None => behind,
        };
        Self {
            at: (self.at.0, self.at.1 + step),
            ahead: Some(ahead),
        }
    }

    /// Make room for one that comes to stand right before `near`, or right after it.
    const fn yields(&mut self, near: Self, is_before: bool) {
        if self.at.0 != near.at.0 {
            return;
        }
        if is_before && self.at.1 < near.at.1 {
            self.at.1 -= 1;
        }
        if !is_before && self.at.1 > near.at.1 {
            self.at.1 += 1;
        }
    }
}

/// The one that another comes to stand beside, as it is at that moment.
struct Near {
    spot: Spot,
    rank: Rank,
    waited: Tally,
    behind: usize,
}

impl List {
    /// Put the item at `moved` where `change` wants it. It takes the rank of the one that it stands
    /// beside, and how long that one has waited, so that waiting does not part them again.
    pub(super) fn put(&mut self, moved: usize, change: &ListChange) {
        let ListChange::Set(Changed {
            before: Some(place),
            ..
        }) = change
        else {
            return;
        };
        let Some(near) = self.beside(moved, place) else {
            return;
        };
        let is_before = matches!(place, Place::Before(_));
        for item in &mut self.items {
            item.spot.yields(near.spot, is_before);
        }
        if let Some(item) = self.items.get_mut(moved) {
            item.spot = near.spot.beside(is_before, near.behind);
            item.add.rank = near.rank;
            item.waited = near.waited;
        }
    }

    /// Whether what `id` is to come before, and what it is to need, is there and can be.
    pub(super) fn may_set(&self, id: &ItemId, set: &Changed) -> Result<(), Refusal> {
        self.may_stand(id, set.before.as_ref())?;
        self.may_need(id, set.needs.as_deref().unwrap_or_default())
    }

    fn may_stand(&self, id: &ItemId, before: Option<&Place>) -> Result<(), Refusal> {
        let Some(Place::Before(near)) = before else {
            return Ok(());
        };
        let item = self
            .get(near)
            .ok_or_else(|| Refusal::Unknown(near.clone()))?;
        let is_urgent = |item: &Item| self.at(self.clock.at_ms()).rank(item) == Rank::URGENT;
        let why = if near == id {
            "cannot stand before itself".to_owned()
        } else if !item.is_open() {
            format!("cannot stand before {near}, which is over")
        } else if is_urgent(item) && !self.get(id).is_some_and(is_urgent) {
            format!("cannot stand before {near}, which is urgent: give it rank 0 too")
        } else {
            return Ok(());
        };
        let item = id.clone();
        Err(Refusal::NotYours { item, why })
    }

    fn beside(&self, moved: usize, place: &Place) -> Option<Near> {
        let moved = self.items.get(moved)?;
        let moment = self.at(self.clock.at_ms());
        let behind = moment.behind();
        let key = |at: usize, item: &Item| {
            let behind = behind.get(at).copied().unwrap_or_default();
            (moment.rank(item), item.spot.key(behind))
        };
        let others = self.items.iter().enumerate();
        let mut others = others.filter(|(_, item)| item.is_open() && item.id != moved.id);
        let (at, near) = match place {
            Place::Before(id) => others.find(|(_, item)| item.id == *id),
            Place::Last => others.max_by_key(|(at, item)| key(*at, item)),
        }?;
        let (rank, waited) = moment.standing(near);
        // Only who says so makes something urgent.
        let highest = moved.add.rank.min(Rank::FIRST);
        Some(Near {
            spot: near.spot,
            rank: rank.max(highest),
            waited,
            behind: behind.get(at).copied().unwrap_or_default(),
        })
    }
}

impl Moment<'_> {
    /// The rank of `item` and its waiting, as another would need them to stand where it stands:
    /// what it has from the items that wait for it counts as its own.
    fn standing(&self, item: &Item) -> (Rank, Tally) {
        let rank = self.rank(item);
        let is_own = risen(item, self.total_ms) == rank;
        let own = is_own.then_some((item.add.rank, item.waited));
        own.unwrap_or_else(|| (rank, Tally::default()))
    }
}
