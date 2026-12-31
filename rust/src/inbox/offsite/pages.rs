//! What of this machine's copy goes into one file.

use std::collections::{BTreeMap, BTreeSet};
use std::io;

use super::index::Part;
use crate::fleet::sealed::FULL;
use crate::inbox::chat::Chat;
use crate::inbox::room::Writer;
use crate::session::ids::PileId;

impl Chat {
    /// How long each book is here.
    pub(super) fn lengths(&self) -> BTreeMap<Writer, u64> {
        let books = self.books();
        let all = books.all.iter();
        all.map(|(writer, book)| (writer.clone(), book.len()))
            .collect()
    }

    /// Those lines of a book, as one file.
    pub(super) fn part(&self, writer: &Writer, from: u64, upto: u64) -> Part {
        let books = self.books();
        let measured = books.all.get(writer).map(|book| book.measured(from, upto));
        let (bytes, out) = measured.unwrap_or_default();
        Part {
            machine: writer.machine.clone(),
            born: writer.born,
            from,
            upto,
            bytes,
            out,
        }
    }

    /// The lines `from` to `upto` of a book, or as many of them as fill a file, and which those are.
    pub(super) fn page(
        &self,
        writer: &Writer,
        from: u64,
        upto: u64,
    ) -> io::Result<(Vec<u8>, Part)> {
        let books = self.books();
        let book = books.all.get(writer).ok_or(io::ErrorKind::NotFound)?;
        let mut lines = book.lines(from, FULL)?;
        lines.truncate(usize::try_from(upto + 1 - from).unwrap_or(usize::MAX));
        drop(books);
        let upto = from + lines.len() as u64 - 1;
        lines.push(Vec::new());
        Ok((lines.join(&b'\n'), self.part(writer, from, upto)))
    }

    /// The pictures and files that a post shows.
    pub(super) fn shown_files(&self) -> BTreeSet<PileId> {
        self.books().piles.keys().cloned().collect()
    }
}
