//! Which posts of a conversation are to be seen, and how far each machine's are known.

use std::collections::BTreeMap;

use super::{Line, Place, Room, Sort, Writer};
use crate::inbox::post::{PostId, Upto};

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

    /// The posts that are to be seen after `after`, in their order, each with its place, and that
    /// of the words that took the place of its own.
    #[must_use]
    pub fn seen(&self, after: u64) -> Vec<(PostId, Place, Option<Place>)> {
        let is_seen = |(id, line): &(&PostId, &Line)| {
            line.at_ms >= after && !self.is_gone(id) && !self.is_old_card(id, line)
        };
        let mut seen: Vec<_> = self.lines.iter().filter(is_seen).collect();
        seen.sort_by_key(|(id, line)| (line.at_ms, *id));
        let place = |(id, line): (&PostId, &Line)| {
            let edited = self.marks.get(id).and_then(|marks| marks.edited.as_ref());
            let edited = edited.map(|(_, place)| place.clone());
            (id.clone(), line.place.clone(), edited)
        };
        seen.into_iter().map(place).collect()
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
