//! Whether the children at work show any sign of life.

use super::{IDLE_MS, Keeper};
use crate::session::event::Author;
use crate::session::ids::{ItemId, SessionId};
use crate::session::list::{List, ListChange, Notice, Owner, Stage, State};
use crate::session::log::LogError;

/// The item that `child` is at, or could begin and has not, unless something was noticed of it
/// already.
fn in_hand(list: &List, child: &SessionId, now: u64) -> Option<ItemId> {
    let (its, now) = (Owner::Child(child.clone()), list.at(now));
    let mut items = list.items().iter().filter(|item| item.owner == its);
    let going = items.clone().find(|item| item.stage == Stage::Going);
    let in_hand = going.or_else(|| items.find(|item| now.state(item) == State::Is(Stage::New)));
    let in_hand = in_hand.filter(|item| item.notice.is_none());
    in_hand.map(|item| item.id.clone())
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
            .filter(|one| !one.is_waiting && now.saturating_sub(one.at_ms) >= IDLE_MS);
        let idle: Vec<(ItemId, u64)> = self.cx.journal.list(|list| {
            let idle = quiet.filter_map(|one| Some((in_hand(list, &one.id, now)?, one.at_ms)));
            idle.collect()
        });
        idle.into_iter().try_for_each(|(item, since_ms)| {
            let idle = ListChange::Noticed(Notice::Idle { since_ms });
            self.say(&item, idle, Some(Author::Harness))
        })
    }
}
