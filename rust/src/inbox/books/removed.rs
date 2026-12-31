//! Taking out what the person removed.

use super::Books;
use crate::inbox::post::PostId;
use crate::session::pile::Piles;

impl Books {
    /// Take the words of a post out of the copy that is here.
    pub(super) fn forget(&mut self, id: &PostId) {
        let first = self.of.get(id).map(|(_, place)| place);
        for place in first
            .into_iter()
            .chain(self.twice.get(id).into_iter().flatten())
        {
            let book = self.all.get_mut(place.writer.as_ref());
            if let Some(Err(error)) = book.map(|book| book.take_out(|n| n == place.n)) {
                tracing::warn!(%error, "a post that was removed is still on the disk");
            }
        }
        self.forget_files(id);
    }

    /// Take away what only the post `id` showed.
    fn forget_files(&mut self, id: &PostId) {
        let kept = Piles::of(&self.dir);
        self.piles.retain(|pile, shown| {
            let is_last = shown.remove(id) && shown.is_empty();
            if is_last && let Some(path) = kept.path(pile) {
                // One that is not here any more is as good, and another is swept later.
                let _ = std::fs::remove_file(path);
            }
            !is_last
        });
    }
}
