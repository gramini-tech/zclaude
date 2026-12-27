//! The checks of items: which are due, and what follows when one has run.

use std::collections::BTreeSet;

use serde_json::Value;

use super::super::Loop;
use super::{Track, check_of, own_of, written};
use crate::model::kinds::Kind;
use crate::native::opinion::{Shows, Work, is_scratch};
use crate::native::team::CHECKED;
use crate::native::tools::Cx;
use crate::native::tools::list::LIMIT;
use crate::native::tools::list::evidence::{changes_code, is_code, shown_by};
use crate::native::tools::shell::quietly;
use crate::native::wake::now_ms;
use crate::session::event::{Author, Body, Level, RunEnd};
use crate::session::ids::CallId;
use crate::session::journal::Proof;
use crate::session::list::{How, Item, ListChange, Stage};
use crate::session::log::LogError;

/// A check that is to be run, or was, and the items that it shows.
pub(super) struct Due {
    pub command: String,
    pub items: Vec<Item>,
    /// What came of it already, where nothing has changed since.
    known: Option<bool>,
}

/// Whether running `key` runs `check`, whose end is then that of the whole line.
pub(super) fn runs(key: &str, check: &str) -> bool {
    let before = key.strip_suffix(check);
    before.is_some_and(|before| before.is_empty() || before.ends_with("&& "))
}

/// Whether something was changed for `item` since it was put on the list: a check that passed before
/// shows nothing of it.
fn has_worked(work: &Work<'_>, item: &Item) -> bool {
    let mut steps = work.steps().iter().filter(|step| step.seq > item.added);
    if item.add.kind.is_some_and(|kind| !kind.changes_files()) {
        return steps.next().is_some();
    }
    let mut rewritten = work.rewritten().filter(|(seq, _)| *seq > item.added);
    steps.any(|step| step.touched.iter().any(|one| !is_scratch(&one.path)))
        || rewritten.any(|(_, path)| !is_scratch(path))
}

/// Whether a program other than `check` has run for `item`. It may have changed what nobody read, so
/// at the end of a turn its check is worth a run.
fn has_run(work: &Work<'_>, item: &Item, check: &str) -> bool {
    let mut steps = work.steps().iter().filter(|step| step.seq > item.added);
    steps.any(|step| {
        let is_check = step.key().is_some_and(|key| runs(&key, check));
        !is_check && step.shows().is_some_and(acts)
    })
}

/// Whether a command that is for this may change something.
pub(super) const fn acts(shows: Shows) -> bool {
    matches!(shows, Shows::Run | Shows::Release)
}

fn folder(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(folder, _)| folder)
}

/// The files of the program that were changed, each with when that was seen.
fn changed<'a>(work: &'a Work<'_>) -> impl Iterator<Item = (u64, &'a str)> {
    let edited = work.steps().iter();
    let edited =
        edited.flat_map(|step| changes_code(step).into_iter().map(|path| (step.seq, path)));
    let rewritten = work.rewritten().filter(|(_, path)| is_code(path));
    edited.chain(rewritten)
}

/// The last event that says that `item` is done: its check may have passed again since.
fn shown_at(work: &Work<'_>, item: &Item) -> u64 {
    let again = work
        .events
        .iter()
        .rev()
        .find_map(|event| match &event.body {
            Body::Told { key, value, .. } if key == CHECKED => {
                let is_its = value.get("item").and_then(Value::as_str) == Some(item.id.as_str());
                (is_its && value.get("ok") == Some(&Value::Bool(true))).then_some(event.seq)
            }
            _ => None,
        });
    again.unwrap_or_default().max(item.moved)
}

/// Whether files beside those that `item` changed have changed since it was last shown to be done.
fn is_outdated(work: &Work<'_>, item: &Item) -> bool {
    let shown = shown_at(work, item);
    let between = |from: u64, to: u64| {
        let all = changed(work).filter(move |(seq, _)| *seq > from && *seq <= to);
        all.map(|(_, path)| folder(path))
    };
    let own: BTreeSet<&str> = between(item.begun, item.moved).collect();
    between(shown, u64::MAX).any(|later| own.is_empty() || own.contains(later))
}

/// How `command` ended last, where nothing that a program is made of has changed since.
fn known(work: &Work<'_>, command: &str) -> Option<bool> {
    let steps = work.steps();
    let at = steps
        .iter()
        .rposition(|step| step.key().is_some_and(|key| runs(&key, command)))?;
    let step = steps.get(at)?;
    if work.still_runs(step).is_some() || changed(work).any(|(seq, _)| seq > step.seq) {
        return None;
    }
    match step.how {
        RunEnd::Ok => Some(true),
        RunEnd::Failed { .. } => Some(false),
        _ => None,
    }
}

/// The checks that are due among `items`, each once.
fn due(work: &Work<'_>, items: Vec<(Item, bool)>) -> Vec<Due> {
    let mut all: Vec<Due> = Vec::new();
    for (item, is_ready) in items {
        let Some(command) = check_of(&item) else {
            continue;
        };
        let is_due = match item.stage {
            Stage::New | Stage::Going => {
                let is_tried = has_worked(work, &item) || has_run(work, &item, &command);
                is_ready && (item.by.is_some() || is_tried)
            }
            Stage::Verified => {
                item.add.kind.is_some_and(Kind::is_run_again) && is_outdated(work, &item)
            }
            _ => false,
        };
        if !is_due {
            continue;
        }
        if let Some(one) = all.iter_mut().find(|one| one.command == command) {
            one.items.push(item);
        } else {
            all.push(Due {
                known: known(work, &command),
                command,
                items: vec![item],
            });
        }
    }
    all
}

/// The items that a check which has passed completes: those that were begun, and one that was not
/// where no other has the same check.
fn completed(items: &[Item]) -> impl Iterator<Item = &Item> {
    let open = items.iter().filter(|item| item.is_open()).count();
    let is_shown =
        move |item: &&Item| item.stage == Stage::Going || (item.stage == Stage::New && open == 1);
    items.iter().filter(is_shown)
}

impl Loop {
    /// The call `id` was the check of `items`, and it passed.
    pub(super) async fn is_shown(
        &self,
        items: Vec<Item>,
        id: &CallId,
        key: String,
    ) -> Result<(), LogError> {
        let look = move |work: &Work<'_>| {
            let step = work.find(&key).and_then(|at| work.steps().get(at))?;
            if work.still_runs(step).is_some() {
                return None;
            }
            let level = shown_by(work, &key).map_or(Level::Checked, |(_, level)| level);
            let shown = completed(&items).filter(|item| has_worked(work, item));
            Some((level, shown.cloned().collect::<Vec<Item>>()))
        };
        let seen = self.cx.blocking(move |cx| cx.past.judge(cx, look)).await;
        let Some((level, items)) = seen.flatten() else {
            return Ok(());
        };
        for item in items {
            self.proves(&item, id.clone(), level)?;
        }
        Ok(())
    }

    fn proves(&self, item: &Item, evidence: CallId, level: Level) -> Result<(), LogError> {
        let proof = Proof {
            done: ListChange::Done { evidence, level },
            by: item.add.check().cloned(),
            shown: "its check passes".to_owned(),
        };
        written(self.journal.prove(&item.id, proof))
    }

    pub(super) fn is_undone(&self, items: &[Item], why: &str) -> Result<(), LogError> {
        for item in items.iter().filter(|item| item.stage == Stage::Verified) {
            let change = ListChange::Verify {
                ok: false,
                by: item.add.check().cloned().unwrap_or(How::Look),
                shown: why.to_owned(),
            };
            let by = Some(Author::Harness);
            written(self.journal.say_of(&item.id, change, by))?;
        }
        Ok(())
    }

    /// What this session has on its list that a command shows, each with whether it is ready.
    fn with_checks(&self) -> Vec<(Item, bool)> {
        let is_off = self.cx.past.is_off();
        self.journal.list(|list| {
            let moment = list.at(now_ms());
            let own = own_of(list);
            // Without opinions what a child was started for is judged all the same.
            let own = own.filter(|item| !is_off || item.by.is_some());
            own.filter(|item| check_of(item).is_some())
                .map(|item| (item.clone(), moment.state(item).is_ready()))
                .collect()
        })
    }

    /// Run the checks that are due, whatever is said of the work; whether the model goes on because
    /// one fails.
    pub(in crate::native::turn) async fn is_not_done(
        &mut self,
        track: &mut Track,
    ) -> Result<bool, LogError> {
        if !std::mem::take(&mut track.is_open) {
            return Ok(false);
        }
        let items = self.with_checks();
        let look = move |cx: &Cx| cx.past.with(cx, |work| due(work, items));
        let mut is_back = false;
        for one in self.cx.blocking(look).await? {
            let (is_ok, printed) = match one.known {
                Some(is_ok) => (is_ok, String::new()),
                None => quietly(&one.command, LIMIT, &self.cx).await,
            };
            if self.cx.cancel.is_cancelled() {
                return Ok(false);
            }
            is_back |= self.is_judged(track, &one, is_ok, printed).await?;
        }
        Ok(is_back)
    }

    /// Say what a check came to; whether the model goes on because of it.
    async fn is_judged(
        &mut self,
        track: &mut Track,
        one: &Due,
        is_ok: bool,
        printed: String,
    ) -> Result<bool, LogError> {
        if !is_ok {
            return self.has_failed(track, one, printed).await;
        }
        for item in &one.items {
            self.checked(item, &one.command, true, String::new(), None)?;
        }
        for item in completed(&one.items) {
            self.proves(item, CallId("check".to_owned()), Level::Checked)?;
        }
        Ok(false)
    }
}

#[cfg(test)]
mod tests;
