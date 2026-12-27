//! Whether the children at work show any sign of life.

use super::{IDLE_MS, Keeper};
use crate::session::event::Author;
use crate::session::ids::{ItemId, SessionId};
use crate::session::list::{List, ListChange, Notice, Owner, Stage};
use crate::session::log::LogError;

/// The item that `child` is at, unless something was noticed of it already.
fn going(list: &List, child: &SessionId) -> Option<ItemId> {
    let its = Owner::Child(child.clone());
    let mut items = list.items().iter();
    let going =
        items.find(|item| item.stage == Stage::Going && item.notice.is_none() && item.owner == its);
    going.map(|item| item.id.clone())
}

impl Keeper {
    /// Ask the daemon for each child's last sign of life.
    pub(super) async fn are_alive(&self, now: u64) -> Result<(), LogError> {
        if self.cx.journal.children_at_work().is_empty() {
            return Ok(());
        }
        let me = &self.cx.journal.opened().id;
        // Where it does not answer, it is asked again.
        let all = self.cx.team.alive(me).await.unwrap_or_default();
        let quiet = all
            .iter()
            .filter(|one| !one.is_busy && now.saturating_sub(one.at_ms) >= IDLE_MS);
        let idle: Vec<(ItemId, u64)> = self.cx.journal.list(|list| {
            let idle = quiet.filter_map(|one| Some((going(list, &one.id)?, one.at_ms)));
            idle.collect()
        });
        idle.into_iter().try_for_each(|(item, since_ms)| {
            let idle = ListChange::Noticed(Notice::Idle { since_ms });
            self.say(&item, idle, Some(Author::Harness))
        })
    }
}
