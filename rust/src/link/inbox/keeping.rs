//! Keeping the chat: the leader brings it to the owner's Google Drive, where a fleet that is picked
//! up finds it, and a picture that no machine has comes out of there.

use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::fleet::offsite::Offsite;
use crate::inbox::chat::Chat;
use crate::inbox::offsite::{Index, Talk};
use crate::link::Links;
use crate::session::ids::PileId;

/// How long a leader trusts what it read there: files are lost there without a word.
const TRUSTED: Duration = Duration::from_hours(24);

/// What this machine knows of the chat in Google Drive.
pub(in crate::link) struct Known {
    index: Arc<Index>,
    read: Instant,
    /// The term in which this machine led when it read it. Another leader may write there after that.
    term: Option<u64>,
}

impl Links {
    /// The chat of the fleet whose folder `offsite` is, and what is there of it.
    pub(super) fn talk<'a>(&self, offsite: &'a Offsite) -> Option<(Arc<Chat>, Talk<'a>)> {
        // The copy of another fleet is here for a moment after this machine went from one to the other.
        let chat = self.inbox().filter(|chat| chat.fleet() == offsite.fleet)?;
        Some((chat, Talk(self.sealed(offsite)?)))
    }

    fn leads_in(&self) -> Option<u64> {
        self.term_of(&self.me()?)
    }

    /// The leader's part: all of it in Google Drive, and here what another one had brought there.
    pub(in crate::link) async fn brings_talk(&self, offsite: &Offsite) -> Result<(), String> {
        let Some((chat, talk)) = self.talk(offsite) else {
            return Ok(());
        };
        let term = self.leads_in();
        // It is put back once all went well: after a fault it is read anew.
        let known = self.folder().talk.take();
        let known = known.filter(|known| known.term == term && known.read.elapsed() < TRUSTED);
        let (mut index, read) = match known {
            Some(known) => (Arc::unwrap_or_clone(known.index), known.read),
            None => (begun(&talk, &chat).await?, Instant::now()),
        };
        talk.bring_books(&mut index, &chat).await?;
        index.leaves_out_unseen(&chat);
        for pile in index.missing(&chat) {
            // One whose machine is off comes when that is back.
            if self.finds_file(&chat, &pile).await {
                talk.bring_pile(&mut index, &chat.piles(), pile).await?;
            }
        }
        talk.settles(&mut index).await?;
        let index = Arc::new(index);
        self.folder().talk = Some(Known { index, read, term });
        Ok(())
    }

    /// Which file there has what, as it is known here or, where that is not `enough`, read anew.
    pub(super) async fn index_of(
        &self,
        talk: &Talk<'_>,
        enough: impl Fn(&Index) -> bool,
    ) -> Result<Arc<Index>, String> {
        let known = self
            .folder()
            .talk
            .as_ref()
            .map(|known| Arc::clone(&known.index));
        if let Some(index) = known.filter(|index| enough(index)) {
            return Ok(index);
        }
        let index = Arc::new(talk.index().await?);
        let known = &mut self.folder().talk;
        // A leader keeps its own, which is as new.
        if known.as_ref().is_none_or(|known| known.term.is_none()) {
            *known = Some(Known {
                index: Arc::clone(&index),
                read: Instant::now(),
                term: None,
            });
        }
        Ok(index)
    }

    /// Get a picture or a file that no machine has out of Google Drive; whether it is there.
    pub(super) async fn fetches_file(&self, chat: &Chat, pile: &PileId) -> bool {
        let Some(offsite) = self.offsite() else {
            return false;
        };
        let Some((_, talk)) = self.talk(&offsite) else {
            return false;
        };
        let fetched = async {
            let index = self.index_of(&talk, |index| index.pile(pile).is_some());
            talk.fetch(&*index.await?, pile, &chat.piles()).await
        };
        let fetched: Result<bool, String> = fetched.await;
        fetched.unwrap_or_else(|why| {
            tracing::warn!(%pile, %why, "a file of the inbox does not come out of Google Drive");
            false
        })
    }
}

#[cfg(test)]
impl Links {
    /// Whether the chat of this machine lies in Google Drive, as far as it is said until now.
    pub(in crate::link) fn has_brought_talk(&self) -> bool {
        let chat = self.inbox();
        let folder = self.folder();
        let known = folder.talk.as_ref().zip(chat.as_ref());
        known.is_some_and(|(known, chat)| known.index.has_all_of(chat))
    }
}

/// What there is, once all of it is in `chat` as well.
async fn begun(talk: &Talk<'_>, chat: &Arc<Chat>) -> Result<Index, String> {
    let index = talk.index().await?;
    talk.take_back(&index, chat).await?;
    Ok(index)
}
