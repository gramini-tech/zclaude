//! How long a stretch of a book is.

use super::Book;

impl Book {
    /// How many bytes the lines `from` to `upto` take, and how many of them were taken out.
    #[must_use]
    pub fn measured(&self, from: u64, upto: u64) -> (u64, u64) {
        let at = |n: u64| {
            usize::try_from(n)
                .unwrap_or(usize::MAX)
                .min(self.ends.len())
        };
        let ends = self.ends.get(at(from.max(1) - 1)..at(upto + 1));
        let ends = ends.unwrap_or_default();
        let bytes = ends.first().zip(ends.last()).map(|(from, to)| to - from);
        let is_empty = |ends: &&[u64]| matches!(ends, [from, to] if to - from == 1);
        let out = ends.windows(2).filter(is_empty).count();
        (bytes.unwrap_or_default(), out as u64)
    }
}
