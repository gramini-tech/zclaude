//! The lines of the books, there and back.

use std::sync::Arc;

use super::index::{Index, Part};
use super::{Done, Talk, said};
use crate::fleet::offsite::Shared;
use crate::inbox::chat::Chat;
use crate::inbox::room::Writer;
use crate::model::pool;

/// Whether what `file` holds is still to be made anew: more was taken out here since.
pub(super) fn is_outdated(chat: &Chat, part: &Part) -> bool {
    chat.part(&part.writer(), part.from, part.upto).out > part.out
}

impl Talk<'_> {
    /// Take into `chat` what it lacks of what is there.
    ///
    /// # Errors
    ///
    /// Firestore did not give it, or this machine's disk did not take it.
    pub async fn take_back(&self, index: &Index, chat: &Arc<Chat>) -> Done<()> {
        let have = chat.lengths();
        let is_new = |part: &Part| have.get(&part.writer()).is_none_or(|n| *n < part.upto);
        for (file, part) in index.in_order() {
            if !is_new(&part) {
                continue;
            }
            if let Some(plain) = self.0.read(&file).await? {
                let chat = Arc::clone(chat);
                let taken = pool::blocking(move || chat.take(part.rows(&plain))).await;
                taken.map_err(|error| said(&error))?;
            }
        }
        Ok(())
    }

    /// Bring what is missing there of the books, and make anew what holds something that was taken
    /// out here.
    ///
    /// # Errors
    ///
    /// Firestore did not take it.
    pub async fn bring_books(&self, index: &mut Index, chat: &Arc<Chat>) -> Done<()> {
        for (writer, mut from, upto) in index.gaps(&chat.lengths()) {
            while from <= upto {
                let (first, old) = index.joined(&chat.part(&writer, from, upto));
                from = self.puts(index, chat, (&writer, first, upto), &old).await? + 1;
            }
        }
        for (file, part) in index.in_order() {
            if is_outdated(chat, &part) {
                let lines = (&part.writer(), part.from, part.upto);
                self.puts(index, chat, lines, &[file]).await?;
            }
        }
        Ok(())
    }

    /// Put a file with those lines in the place of `old`; the last line that is in it.
    async fn puts(
        &self,
        index: &mut Index,
        chat: &Arc<Chat>,
        (writer, from, upto): (&Writer, u64, u64),
        old: &[String],
    ) -> Done<u64> {
        let (chat, writer) = (Arc::clone(chat), writer.clone());
        let page = pool::blocking(move || chat.page(&writer, from, upto)).await;
        let (plain, part) = page.map_err(|error| said(&error))?;
        let upto = part.upto;
        let file = self.0.make(Shared::TOLD, plain).await?;
        index.puts(file, part, old);
        self.settles_some(index).await?;
        Ok(upto)
    }
}
