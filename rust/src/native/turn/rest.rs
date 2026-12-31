//! When nothing is left to do now: what is to be decided is told, and a turn whose children are
//! at work, or whose items wait for something that comes, rests until then. No model is asked
//! meanwhile.

use std::time::Duration;

use serde_json::json;
use tokio::sync::watch;

use super::list::left::mark;
use super::{Loop, Mind};
use crate::model::kinds::Kind;
use crate::native::cancel::Cancel;
use crate::native::facts;
use crate::native::team::places::Places;
use crate::native::wake;
use crate::session::event::TurnEnd;
use crate::session::list::{Item, List, Owner, Stage, State};
use crate::session::log::LogError;

/// The key of the fact that says what was told of an item, before its name.
const DECIDE: &str = "decide.";

/// Who looks at what is complete, and how closely.
const fn look_at(is_own: bool, is_answer: bool) -> &'static str {
    match (is_own, is_answer) {
        (true, _) => "start a child of kind review for it, then `verify` it with what that found",
        (_, true) => {
            "`verify` it in the reply with which you go on: its answer is all there is to it. Look yourself only where you doubt it"
        }
        _ => "look at what it made or found, then `verify` it with what you saw",
    }
}

/// What whoever leads can do about an item that stands so.
/// `is_answer`: nothing was made for it but an answer.
fn choices(item: &Item, state: &State, is_answer: bool) -> &'static str {
    let is_own = item.owner == Owner::Here;
    match state {
        State::Is(Stage::Complete) => look_at(is_own, is_answer),
        State::Is(Stage::Errored) if is_own => {
            "cut it in two, change its check if that is wrong (never to make it pass), give it `to` a child, ask, or `cancel` it; `start` tries again"
        }
        State::Is(Stage::Errored) => {
            "give it `to` another or to yourself (`lead`), cut it in two, change its kind or its check if that is wrong, ask, or `cancel` it"
        }
        State::Orphaned => {
            "nobody works on it: `set` it `to` the same child again (it knows the files), `to` another, start a child with `item`, take it yourself (`lead`), or `cancel` it"
        }
        State::TimedOut => {
            "give it more time (`within`), `tell` its child what helps, give it `to` another, or stop it; without a word it goes on"
        }
        State::Idle(why) if !why.is_empty() => {
            "nobody works at what it waits for: see to that, give its child something else, or stop the child, which frees its paths and its place"
        }
        State::Idle(_) => "`tell` its child something, stop it, or give the item `to` another",
        State::Blocked(_) => {
            "what it needs will not come: change its `needs`, or `cancel` it with the reason"
        }
        State::Is(_) => {
            "a child calls it urgent: `set` it to `rank` 0 if everybody is to stop for it, else to another"
        }
    }
}

/// How work of this kind went with each model, where that says something about who is to go on.
fn record(item: &Item, state: &State, places: Option<&Places>) -> String {
    let is_about = matches!(state, State::Is(Stage::Errored) | State::TimedOut);
    let kind = item.add.kind.filter(|_| is_about);
    let place = kind.and_then(|kind| Some((kind, places?.get(&kind)?)));
    match place {
        Some((kind, place)) if !place.record.is_empty() => {
            format!(" On record for {}: {}.", Kind::as_str(kind), place.record)
        }
        _ => String::new(),
    }
}

/// What comes next where nothing is left to do now.
enum Next {
    End(TurnEnd),
    /// There is something to do again.
    Again,
    /// Look once more: something has changed.
    Look,
    Wait,
}

fn how(cancel: &Cancel) -> TurnEnd {
    if cancel.is_cancelled() {
        TurnEnd::Stopped
    } else {
        TurnEnd::Done
    }
}

impl Loop {
    /// Tell what only this session can decide, each once for as long as it stands so; whether there
    /// was anything.
    pub(super) async fn decides(&self) -> Result<bool, LogError> {
        let told = self.window.told();
        let open: Vec<(Item, State, String, bool)> = self.journal.list(|list| {
            let moment = list.at(wake::now_ms());
            let all = moment.to_decide().into_iter().filter(|(item, state)| {
                let key = format!("{DECIDE}{}", item.id);
                told.get(&key) != Some(&json!(mark(item, state)))
            });
            all.map(|(item, state)| {
                let is_answer = list.is_an_answer(item);
                (item.clone(), state, moment.line(item), is_answer)
            })
            .collect()
        });
        if open.is_empty() || self.cx.past.is_off() {
            return Ok(false);
        }
        let places = self.cx.team.places(&self.journal.opened().id).await;
        for (item, state, line, is_answer) in open {
            let text = format!(
                "For you to decide: {line}.{} You can: {}.",
                record(&item, &state, places.as_deref()),
                choices(&item, &state, is_answer)
            );
            let key = format!("{DECIDE}{}", item.id);
            let body = facts::tell(&key, json!(mark(&item, &state)), text, None);
            self.journal.append(body)?;
        }
        Ok(true)
    }

    /// A turn is not over while children are at work for it, or while what is left waits for
    /// something that comes. `None`: there is something to do again.
    pub(super) async fn rest(
        &mut self,
        mind: &mut Mind,
        cancel: &Cancel,
    ) -> Result<Option<TurnEnd>, LogError> {
        let mut grew = self.journal.follow();
        loop {
            grew.borrow_and_update();
            match self.next(mind, cancel).await? {
                Next::End(end) => return Ok(Some(end)),
                Next::Again => return Ok(None),
                Next::Look => {}
                Next::Wait if self.is_woken(&mut grew, cancel).await => {}
                Next::Wait => return Ok(Some(TurnEnd::Stopped)),
            }
        }
    }

    async fn next(&mut self, mind: &mut Mind, cancel: &Cancel) -> Result<Next, LogError> {
        match self.is_over(cancel)? {
            Some(end) => Ok(Next::End(end)),
            None => self.looks(mind, cancel).await,
        }
    }

    /// Whether there is something to do after all. That comes before the end: the last thing that was
    /// waited for may be what frees the next item.
    async fn looks(&mut self, mind: &mut Mind, cancel: &Cancel) -> Result<Next, LogError> {
        self.catch_up().await?;
        if self.is_free_again(&mut mind.track)? || self.decides().await? {
            return Ok(Next::Again);
        }
        self.rolls(cancel).await
    }

    /// Somebody may have wished for a new window meanwhile.
    async fn rolls(&mut self, cancel: &Cancel) -> Result<Next, LogError> {
        let Some(wish) = self.wished.now() else {
            return Ok(self.settles(cancel));
        };
        let is_rolled = self.roll(cancel, Some(&wish)).await?;
        Ok(if is_rolled {
            Next::Look
        } else {
            Next::End(TurnEnd::Stopped)
        })
    }

    /// Nothing is to be done now. A stop also takes away what the turn waited for, so it is asked for
    /// after that.
    fn settles(&self, cancel: &Cancel) -> Next {
        if self.waits() {
            Next::Wait
        } else {
            Next::End(how(cancel))
        }
    }

    /// Whether something is still to come for this turn.
    fn waits(&self) -> bool {
        let is_waiting = |list: &List| list.at(wake::now_ms()).waits();
        !self.journal.children_at_work().is_empty() || self.journal.list(is_waiting)
    }

    /// The end of the turn, where somebody wants something else of this session.
    fn is_over(&self, cancel: &Cancel) -> Result<Option<TurnEnd>, LogError> {
        if cancel.is_cancelled() {
            return Ok(Some(TurnEnd::Stopped));
        }
        let is_called = self.is_spoken_to() || self.wakes_in() == Some(0);
        Ok((is_called || self.hear_of_jobs()?).then_some(TurnEnd::Done))
    }

    /// Whether something was said that no request has read. The window may have it already.
    fn is_spoken_to(&self) -> bool {
        !self.unread.is_empty() || self.journal.said_after(self.window.seq())
    }

    /// The milliseconds until the first wake that is to come.
    fn wakes_in(&self) -> Option<u64> {
        let laters = self.journal.laters();
        let due = laters.iter().map(|later| later.due_ms).min()?;
        Some(due.saturating_sub(wake::now_ms()))
    }

    /// Wait for whatever comes first; `false` where the log is closed.
    async fn is_woken(&self, grew: &mut watch::Receiver<u64>, cancel: &Cancel) -> bool {
        let now = wake::now_ms();
        let freed = self.journal.list(|list| list.at(now).due_ms());
        let freed = freed.map(|due| due.saturating_sub(now).max(1));
        let left = self.wakes_in().into_iter().chain(freed).min();
        let time = Duration::from_millis(left.unwrap_or(u64::MAX >> 22));
        let _rest = self.pause.rests();
        tokio::select! {
            () = self.wake.notified() => true,
            changed = grew.changed() => changed.is_ok(),
            () = cancel.cancelled() => true,
            () = tokio::time::sleep(time) => true,
        }
    }
}
