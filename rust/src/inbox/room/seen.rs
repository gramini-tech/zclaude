//! Which posts of a conversation are to be seen, and how far each machine's are known.

use std::collections::BTreeMap;

use super::{Line, Place, Room, Sort, Writer};
use crate::inbox::post::{PostId, Upto};

/// A post that is to be seen.
#[derive(Debug, Clone)]
pub struct Seen {
    pub at_ms: u64,
    pub id: PostId,
    pub place: Place,
    /// Where the words lie that took the place of its own.
    pub edited: Option<Place>,
}

impl Room {
    /// Whether it is a card that a newer one stands for.
    fn is_old_card(&self, id: &PostId, line: &Line) -> bool {
        line.sort == Sort::Card && !self.cards.values().any(|(_, newest)| newest == id)
    }

    /// Forget the cards that newer ones stand for, of the places that `is_over` names; where they lie.
    pub fn drops_old_cards(&mut self, is_over: impl Fn(&Place) -> bool) -> Vec<Place> {
        let is_old = |(id, line): &(&PostId, &Line)| self.is_old_card(id, line);
        let old = self.lines.iter().filter(is_old);
        let old = old.filter(|(_, line)| is_over(&line.place));
        let old: Vec<_> = old
            .map(|(id, line)| (id.clone(), line.place.clone()))
            .collect();
        let drop = |(id, place)| {
            self.lines.remove(&id);
            place
        };
        old.into_iter().map(drop).collect()
    }

    /// The post `id`, where it is to be seen.
    pub(super) fn one_seen(&self, id: &PostId) -> Option<Seen> {
        let line = self.lines.get(id)?;
        let is_seen = !self.is_gone(id) && !self.is_old_card(id, line);
        is_seen.then(|| Seen {
            at_ms: line.at_ms,
            id: id.clone(),
            place: line.place.clone(),
            edited: self.edited(id),
        })
    }

    /// The posts that are to be seen after `after`, in their order.
    #[must_use]
    pub fn seen(&self, after: u64) -> Vec<Seen> {
        let new = self.lines.iter().filter(|(_, line)| line.at_ms >= after);
        let mut seen: Vec<Seen> = new.filter_map(|(id, _)| self.one_seen(id)).collect();
        seen.sort_by(|a, b| (a.at_ms, &a.id).cmp(&(b.at_ms, &b.id)));
        seen
    }

    /// When the person last looked at it, or wrote in it.
    #[must_use]
    pub fn seen_ms(&self) -> u64 {
        let yours = self.lines.values().filter(|line| line.sort == Sort::Yours);
        let wrote_ms = yours.map(|line| line.at_ms).max();
        self.read_ms.max(wrote_ms.unwrap_or_default())
    }

    /// How far each machine's posts of it are known here: what is read once all of it is.
    #[must_use]
    pub fn upto(&self) -> Vec<Upto> {
        let mut upto: BTreeMap<&Writer, u64> = BTreeMap::new();
        for line in self.lines.values() {
            let n = upto.entry(&line.place.writer).or_default();
            *n = (*n).max(line.place.n);
        }
        let upto = upto.into_iter();
        upto.map(|(writer, n)| Upto(writer.machine.clone(), writer.born, n))
            .collect()
    }
}
