//! The list during a turn. What code can see it says itself: the first change begins the next item,
//! a check that passes completes and verifies its item, and one that fails later opens it again.
//! When the turn would end, the checks that are due are run, and whoever works goes on while
//! something is ready.

use std::collections::{BTreeMap, BTreeSet};

use self::checks::{acts, runs};
use super::Loop;
use super::beside::Ran;
use crate::model::kinds::Kind;
use crate::native::opinion::{command_of, shows_line, squeezed};
use crate::native::team::Brief;
use crate::native::wake::now_ms;
use crate::session::event::{Author, Fault, RunEnd, TurnEnd};
use crate::session::ids::ItemId;
use crate::session::journal::Unlisted;
use crate::session::list::{Changed, Failure, Hold, Item, List, ListChange, Owner, Stage};
use crate::session::log::LogError;

mod checks;
mod failed;
pub(super) mod left;
mod spoken;

/// What the loop keeps in mind of the list during one turn.
#[derive(Debug)]
pub(super) struct Track {
    /// Something was done since the checks were last run.
    pub is_open: bool,
    /// The calls of the last reply have changed files.
    pub has_changed: bool,
    /// How often the check of each item has failed with this model.
    pub failed: BTreeMap<ItemId, u32>,
    /// How often it was sent back, and the list's last event then.
    sent: (u32, u64),
    /// What was ready when it wanted to end last.
    ready: BTreeSet<ItemId>,
    /// What its answers of this turn are about: they complete it once the turn ends.
    answered: BTreeSet<ItemId>,
}

impl Default for Track {
    fn default() -> Self {
        Self {
            is_open: true,
            has_changed: false,
            failed: BTreeMap::new(),
            sent: (0, 0),
            ready: BTreeSet::new(),
            answered: BTreeSet::new(),
        }
    }
}

/// A change that is not allowed any more was overtaken by something else that happened.
pub(super) fn written(said: Result<(), Unlisted>) -> Result<(), LogError> {
    match said {
        Ok(()) | Err(Unlisted::Refused(_)) => Ok(()),
        Err(Unlisted::Log(error)) => Err(error),
    }
}

/// What is on the list for this session itself.
fn own_of(list: &List) -> impl Iterator<Item = &Item> {
    let items = list.items().iter();
    items.filter(|item| item.owner == Owner::Here)
}

fn check_of(item: &Item) -> Option<String> {
    item.add.check()?.command().map(squeezed)
}

impl Loop {
    /// Say what a call that has ended means for the list.
    pub(super) async fn follow_up(&self, ran: &Ran) -> Result<(), LogError> {
        if self.cx.past.is_off() || self.journal.list(|list| list.items().is_empty()) {
            return Ok(());
        }
        self.begin_next(ran)?;
        let command = command_of(&ran.call.name, &ran.call.input).map(squeezed);
        let Some(key) = command.filter(|_| matches!(ran.how, RunEnd::Ok | RunEnd::Failed { .. }))
        else {
            return Ok(());
        };
        let shown: Vec<Item> = self.journal.list(|list| {
            let own = own_of(list);
            let own = own.filter(|item| check_of(item).is_some_and(|check| runs(&key, &check)));
            own.cloned().collect()
        });
        if shown.is_empty() {
            return Ok(());
        }
        if ran.how == RunEnd::Ok {
            self.is_shown(shown, &ran.call.id, key).await
        } else {
            self.is_undone(&shown, "its check fails after later changes")
        }
    }

    /// The first call that works on the next item begins it.
    fn begin_next(&self, ran: &Ran) -> Result<(), LogError> {
        let next = self.journal.list(|list| {
            let queue = list.at(now_ms()).queue();
            let next = queue.first()?;
            let is_work = if next.add.kind.is_none_or(Kind::changes_files) {
                ran.has_changed
                    || command_of(&ran.call.name, &ran.call.input)
                        .map(shows_line)
                        .is_some_and(acts)
            } else {
                matches!(
                    ran.call.name.as_str(),
                    "look" | "shell" | "web" | "more" | "edit"
                )
            };
            (is_work && next.stage == Stage::New).then(|| next.id.clone())
        });
        let Some(next) = next else {
            return Ok(());
        };
        let by = Some(Author::Harness);
        written(self.journal.say_of(&next, ListChange::Start, by))
    }

    /// The strongest tier that this child may go on at.
    pub(super) async fn up_to(&self) -> Result<Option<String>, LogError> {
        if self.journal.opened().parent.is_none() {
            return Ok(None);
        }
        let brief = Brief::of(&self.journal.history().await?);
        Ok(brief.and_then(|brief| brief.up_to))
    }

    /// The turn failed: what was in hand is held until an account has room again, or ends so.
    pub(super) fn breaks_off(&self, how: &TurnEnd) -> Result<(), LogError> {
        let fault = match how {
            TurnEnd::Failed(fault) => fault.clone(),
            TurnEnd::Refused => Fault::new("The model refused to go on."),
            TurnEnd::Done | TurnEnd::Stopped => return Ok(()),
        };
        let Some(until) = fault.again_ms else {
            return written(self.journal.fail(Failure::Turn(fault)));
        };
        let going = self.journal.list(|list| {
            let mut own = own_of(list);
            own.find(|item| item.stage == Stage::Going)
                .map(|item| item.id.clone())
        });
        let Some(item) = going else {
            return Ok(());
        };
        let hold = Hold {
            why: "no account has room".to_owned(),
            until_ms: Some(until),
        };
        let set = Changed {
            hold: Some(hold),
            ..Changed::default()
        };
        let by = Some(Author::Harness);
        written(self.journal.say_of(&item, ListChange::Set(set), by))
    }

    /// Whoever leads says something after a turn that failed: what had ended with it is tried again.
    pub(super) fn tries_again(&self) -> Result<(), LogError> {
        let failed: Vec<ItemId> = self.journal.list(|list| {
            let own = own_of(list);
            let failed = own.filter(|item| {
                item.stage == Stage::Errored
                    && matches!(item.failure, Some(Failure::Turn(_) | Failure::Crashed))
            });
            failed.map(|item| item.id.clone()).collect()
        });
        for item in failed {
            let by = Some(Author::Harness);
            written(self.journal.say_of(&item, ListChange::Start, by))?;
        }
        Ok(())
    }
}
