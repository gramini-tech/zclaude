//! The journal and the disk: what has to be on it before something follows, and what is read from it.

use std::sync::Arc;

use serde_json::Value;

use super::Journal;
use crate::model::pool::blocking;
use crate::session::event::{Body, Event};
use crate::session::ids::AskId;
use crate::session::log::{self, LogError};

/// What was said, decided and answered before this was given out is on the disk. Whatever has an
/// effect outside the log asks for one, so none can come before its reason.
#[derive(Debug, Clone, Copy)]
pub struct OnDisk(());

impl Journal {
    /// Wait until everything so far that must not be lost ([`Body::must_last`]) is on the disk.
    /// The disk is asked once for all who wait, and not at all when there is nothing new.
    pub async fn settled(&self) -> Result<OnDisk, LogError> {
        let must_last = self.lock().must_last;
        let mut on_disk = self.on_disk.lock().await;
        if *on_disk < must_last {
            let written = self.lock().log.last();
            let file = Arc::clone(&self.file);
            blocking(move || file.sync_data()).await?;
            *on_disk = written;
        }
        Ok(OnDisk(()))
    }

    /// Every event so far, also those that a rewind took back.
    pub async fn history(self: &Arc<Self>) -> Result<Vec<Event>, LogError> {
        let journal = Arc::clone(self);
        blocking(move || journal.events()).await
    }

    /// The same for a piece of work that is beside the runtime already.
    pub fn events(&self) -> Result<Vec<Event>, LogError> {
        self.lock().log.read()
    }

    /// The answer to an ask that is open or was, made at event `asked` or after it.
    pub async fn answer_to(&self, id: &AskId, asked: u64) -> Result<Option<Value>, LogError> {
        let mut grew = self.grew.subscribe();
        loop {
            if self.lock().glance.ask(id).is_none() {
                break;
            }
            if grew.changed().await.is_err() {
                return Ok(None);
            }
        }
        self.settled().await?;
        let (home, session) = (self.home.clone(), self.opened.id.clone());
        let events = blocking(move || log::read(&home, &session, asked)).await?;
        let answer = events.into_iter().rev().find_map(|event| match event.body {
            Body::Answered { ask, value, .. } if ask == *id => Some(value),
            _ => None,
        });
        Ok(answer)
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{journal, say};
    use super::*;

    #[tokio::test]
    async fn the_disk_is_waited_for_once_for_all_that_must_last_and_for_nothing_else() {
        let (_dir, journal) = journal();
        let on_disk = async || *journal.on_disk.lock().await;
        journal.append(Body::Folding { off: true }).unwrap();
        journal.settled().await.unwrap();
        assert_eq!(on_disk().await, 0, "nothing here has to last");
        journal.take(&say("a")).unwrap();
        journal.take(&say("b")).unwrap();
        journal.append(Body::Folding { off: true }).unwrap();
        let (one, other) = tokio::join!(journal.settled(), journal.settled());
        assert!(one.is_ok() && other.is_ok());
        assert_eq!(on_disk().await, 5, "all that was written went with it");
        journal.append(Body::Folding { off: true }).unwrap();
        journal.settled().await.unwrap();
        assert_eq!(on_disk().await, 5, "the disk is not asked again");
    }
}
