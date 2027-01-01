//! What other posts say of one: that it was read, answered, changed, signed or taken away.

use std::collections::{BTreeMap, BTreeSet};

use super::{Place, Rank, Room, name_of, newer};
use crate::inbox::post::{How, Post, PostId, Stands, What};
use crate::session::ids::SessionId;

/// What other posts say of one.
#[derive(Debug, Clone, Default)]
pub(super) struct Marks {
    pub(super) taken: Vec<Stands>,
    pub(super) answered: BTreeSet<Rank>,
    pub(super) edited: Option<(Rank, Place)>,
    pub(super) signs: BTreeMap<String, (Rank, String)>,
    pub(super) later: Option<(Rank, u64)>,
    pub(super) became: Option<(Rank, u32, How)>,
    pub(super) next: Option<PostId>,
    pub(super) is_removed: bool,
}

impl Room {
    /// What is said of the post `id`.
    pub(super) fn of(&mut self, id: &PostId) -> &mut Marks {
        self.marks.entry(id.clone()).or_default()
    }

    /// What it says of another post.
    pub(super) fn marks(&mut self, post: &Post, rank: Rank, place: Place) {
        match &post.what {
            What::Edited { of: id, .. } => newer(&mut self.of(id).edited, rank, place),
            What::Sign { of: id, sign } => self.signed(id, name_of(&post.by), (rank, sign)),
            What::Taken { of: id } => self.of(id).taken.extend(post.stands.clone()),
            What::Later { of: id, until_ms } => newer(&mut self.of(id).later, rank, *until_ms),
            What::Removed { of: id } => self.of(id).is_removed = true,
            What::Became {
                of: id,
                version,
                how,
            } => {
                let marks = self.of(id);
                if marks.became.as_ref().is_none_or(|(held, ..)| *held < rank) {
                    marks.became = Some((rank, *version, how.clone()));
                }
            }
            What::Paper {
                before: Some(before),
                ..
            } => self.of(before).next = Some(post.id.clone()),
            What::Note {
                title, replaces, ..
            } => self.noted((rank, &post.id), title, replaces.as_ref()),
            What::Card { key, .. } => {
                let key = (name_of(&post.by), key.clone());
                let held = self.cards.entry(key).or_default();
                *held = rank.max(std::mem::take(held));
            }
            _ => {}
        }
    }

    /// Each has one sign under a post: the last.
    fn signed(&mut self, id: &PostId, by: String, (rank, sign): (Rank, &str)) {
        let slot = self.of(id).signs.entry(by).or_default();
        if slot.0 < rank {
            *slot = (rank, sign.to_owned());
        }
    }

    /// Whether an agent has answered this message of the person's.
    #[must_use]
    pub fn is_answered(&self, id: &PostId) -> bool {
        let marks = self.marks.get(id);
        marks.is_some_and(|marks| !marks.answered.is_empty())
    }

    /// Whether an agent has it in its context.
    #[must_use]
    pub fn is_taken(&self, id: &PostId) -> bool {
        let marks = self.marks.get(id);
        marks.is_some_and(|marks| !marks.taken.is_empty())
    }

    /// Whether the session `id` has it in its context.
    #[must_use]
    pub fn is_taken_by(&self, id: &PostId, session: &SessionId) -> bool {
        let taken = self.marks.get(id).map(|marks| marks.taken.as_slice());
        let mut taken = taken.unwrap_or_default().iter();
        taken.any(|at| at.session == *session)
    }

    /// The words that took the place of those of `id`, by their post.
    #[must_use]
    pub fn edited(&self, id: &PostId) -> Option<Place> {
        let (_, place) = self.marks.get(id)?.edited.as_ref()?;
        Some(place.clone())
    }

    /// Whether the session has gone back behind event `at` of its log.
    pub(super) fn is_unlearned(&self, at: &Stands) -> bool {
        let of = self.unlearned.iter().rev();
        let mut rest = u64::MAX;
        // The last one first: one that was taken back itself says nothing any more.
        let mut ranges: Vec<_> = of.filter(|(session, ..)| *session == at.session).collect();
        ranges.sort_by_key(|(_, _, upto)| std::cmp::Reverse(*upto));
        for (_, from, upto) in ranges {
            if *upto >= rest {
                continue;
            }
            if (*from..*upto).contains(&at.seq) {
                return true;
            }
            rest = *from;
        }
        false
    }
}
