//! How much an item is given: how hard whoever works on it thinks, and how long it may take.

use serde_json::json;

use super::Loop;
use super::list::written;
use crate::model::effort::Effort;
use crate::native::tools::list::more::raised;
use crate::native::wake::now_ms;
use crate::session::event::{Author, Body};
use crate::session::ids::SessionId;
use crate::session::list::{Changed, Item, ListChange};
use crate::session::log::LogError;
use crate::session::options::EFFORT;

/// After so many failures of its check on the way, whoever works on an item has more room for it
/// unasked: models ask late, or never.
const MISSES: u32 = 3;

impl Loop {
    /// Whatever comes before a request is written: what is begun anew, how hard to think, what is new.
    pub(super) async fn sets_out(&mut self) -> Result<(), LogError> {
        self.takes_back().await?;
        self.thinks_harder()?;
        self.tell_facts().await
    }

    /// Who leads this session, if anybody does.
    pub(super) fn lead(&self) -> Option<&SessionId> {
        self.journal.opened().parent.as_ref()
    }

    fn effort(&self) -> Option<Effort> {
        self.wish().effort.as_deref().and_then(Effort::parse)
    }

    /// How hard whoever works on `item` thinks now.
    pub(super) fn effort_for(&self, item: &Item) -> Effort {
        item.add.effort.max(self.effort()).unwrap_or_default()
    }

    pub(super) fn sets(&self, item: &Item, set: Changed) -> Result<(), LogError> {
        let by = Some(Author::Harness);
        written(self.journal.say_of(&item.id, ListChange::Set(set), by))
    }

    /// The check of `item` has failed once more while a child works on it. Often enough, that says that
    /// there is more in it than its brief does.
    pub(super) fn gives_room(&self, item: &Item, misses: u32) -> Result<(), LogError> {
        if misses != MISSES || item.raises > 0 || self.lead().is_none() {
            return Ok(());
        }
        let why = format!("its check has failed {MISSES} times");
        self.sets(item, raised(item, self.effort().unwrap_or_default(), &why))?;
        self.tell("room", &format!(
            "The check of {} has failed {MISSES} times. You have twice the time for it now and think harder: go back to what was asked, and find the cause before you change anything else.",
            item.id
        ))
    }

    /// A child thinks as hard as what it has in hand says, and not less than before: some
    /// models store the whole conversation anew with every change.
    fn thinks_harder(&self) -> Result<(), LogError> {
        let wanted = self.journal.list(|list| {
            let queue = list.at(now_ms()).queue();
            queue.first().and_then(|item| item.add.effort)
        });
        let now = self.effort().unwrap_or_default();
        let Some(effort) = wanted.filter(|effort| self.lead().is_some() && *effort > now) else {
            return Ok(());
        };
        let values = [(EFFORT.to_owned(), json!(effort))].into();
        self.journal.append(Body::Set { values }).map(|_| ())
    }
}
