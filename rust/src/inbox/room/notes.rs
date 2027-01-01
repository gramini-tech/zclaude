//! The notes of a channel, and what of a channel the person has seen.

use super::{Place, Rank, Room};
use crate::inbox::post::PostId;

/// The sign of the person's under a note that they are through with.
pub const DONE: &str = "done";

impl Room {
    /// It holds a note now, which may stand for an older one.
    pub(super) fn noted(
        &mut self,
        (rank, id): (Rank, &PostId),
        title: &str,
        older: Option<&PostId>,
    ) {
        if let Some(older) = older {
            self.of(older).next = Some(id.clone());
        }
        self.notes.insert(rank, title.to_owned());
    }

    /// Whether the person has seen all up to `place`.
    #[must_use]
    pub fn has_read(&self, place: &Place) -> bool {
        let read = self.read.get(place.writer.as_ref());
        read.is_some_and(|read| *read >= place.n)
    }

    /// Whether they have still to see the post `id`.
    #[must_use]
    pub fn is_unseen(&self, id: &PostId, now: u64) -> bool {
        let line = self.lines.get(id);
        line.is_some_and(|line| self.is_unread(id, line, now))
    }

    fn is_over(&self, id: &PostId) -> bool {
        let Some(marks) = self.marks.get(id) else {
            return false;
        };
        let mut signs = marks.signs.values();
        marks.is_removed || marks.next.is_some() || signs.any(|(_, sign)| sign == DONE)
    }

    /// Its notes with their titles, the newest first: those that were not taken away, that no newer
    /// one stands for and that the person is not through with.
    pub fn notes(&self) -> impl Iterator<Item = (&PostId, &str)> {
        let notes = self.notes.iter().rev();
        let open = notes.filter(|((_, id), _)| !self.is_over(id));
        open.map(|((_, id), title)| (id, title.as_str()))
    }
}
