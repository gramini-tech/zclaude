//! Letting go what this machine need not have of the chat on its own disk.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use super::is_open;
use crate::inbox::chat::Chat;
use crate::inbox::tidy::ROOM;
use crate::link::Links;
use crate::model::pool;
use crate::session::ids::PileId;

/// How often this machine looks what it need not keep.
const TIDY: Duration = Duration::from_hours(1);

/// How much of the disk the chat took when it was last looked at.
#[derive(Default)]
pub(in crate::link) struct Size(AtomicU64);

impl Links {
    pub(super) async fn keeps_it_tidy(self: Arc<Self>) {
        let mut inbox = self.inbox.subscribe();
        loop {
            let chat = is_open(&mut inbox).await;
            if let Err(why) = self.tidies(&chat).await {
                tracing::warn!(%why, "the inbox takes more of the disk than it need");
            }
            tokio::select! {
                _ = inbox.changed() => {}
                () = tokio::time::sleep(TIDY) => {}
            }
        }
    }

    async fn tidies(&self, chat: &Arc<Chat>) -> Result<(), String> {
        let of = Arc::clone(chat);
        let bytes = pool::blocking(move || of.tidies()).await;
        let bytes = bytes.map_err(|error| error.to_string())?;
        self.inbox_size.0.store(bytes, Ordering::Relaxed);
        let offsite = self.offsite().filter(|_| bytes > ROOM);
        let Some((_, talk)) = offsite.as_deref().and_then(|offsite| self.talk(offsite)) else {
            return Ok(());
        };
        let index = self.index_of(&talk, |_| true).await?;
        let of = Arc::clone(chat);
        let is_there = move |pile: &PileId| index.pile(pile).is_some();
        let gone = pool::blocking(move || of.lets_go(bytes - ROOM, is_there)).await;
        gone.map_err(|error| error.to_string())
    }

    /// How much of the disk the chat takes, as of the last hour.
    pub(in crate::link) fn inbox_bytes(&self) -> u64 {
        self.inbox_size.0.load(Ordering::Relaxed)
    }
}
