//! What happens to a list without anybody saying it: an item runs out of time, a child falls
//! silent, the machine was away, what one child finished is what another waits for. One task per
//! session follows its log and sleeps until the next moment that matters. Everything it says is
//! worked out from the log, so saying it again after a restart changes nothing.

use std::collections::BTreeMap;
use std::time::Duration;

use serde_json::json;

use crate::model::store::write_text_atomic;
use crate::native::facts;
use crate::native::tools::Cx;
use crate::native::wake::now_ms;
use crate::session::event::Author;
use crate::session::ids::{ItemId, SessionId};
use crate::session::journal::{Journal, Unlisted};
use crate::session::list::{AWAY, List, ListChange, Notice, saved};
use crate::session::log::{self, LogError};

mod alive;
mod forward;

/// Look after the list of a session for as long as the task is not aborted.
#[must_use]
pub fn begin(cx: &Cx) -> tokio::task::JoinHandle<()> {
    tokio::spawn(Keeper::new(cx.clone(), now_ms()).keep())
}

/// While a turn is open the list is looked at this often, whatever happens or not: a machine that
/// slept shows itself by it. The daemon looks as often after those that nobody works in.
pub const TICK_MS: u64 = 5 * 60_000;
/// The copy on the disk is written this often at most: until then the end of the log has the rest.
const SAVE_MS: u64 = 10_000;
/// Shorter absences are not worth a line in the log.
const AWAY_MS: u64 = 2 * 60_000;
/// So long without a sign of life is idle. Of 16,426 recorded gaps the longest was 9.3 minutes.
const IDLE_MS: u64 = 10 * 60_000;

/// A worker takes up a session whose turn was open: nobody worked on it since its last event.
pub fn was_away(journal: &Journal) -> Result<(), LogError> {
    let since = journal.list(List::quiet_since);
    let away = since.map_or(0, |since| now_ms().saturating_sub(since));
    tell_away(journal, away)
}

fn tell_away(journal: &Journal, ms: u64) -> Result<(), LogError> {
    if ms < AWAY_MS {
        return Ok(());
    }
    let away = facts::tell(AWAY, json!(ms), String::new(), None);
    journal.append(away).map(|_| ())
}

pub struct Keeper {
    cx: Cx,
    /// What each child was told of the items of others.
    told: BTreeMap<(SessionId, ItemId), forward::Known>,
    looked_ms: u64,
    asked_ms: u64,
    /// Somebody did not take what was sent.
    is_behind: bool,
    /// The last change of the list that is in its copy, and when that was written.
    saved: (u64, u64),
}

impl Keeper {
    #[must_use]
    pub const fn new(cx: Cx, now_ms: u64) -> Self {
        Self {
            cx,
            told: BTreeMap::new(),
            looked_ms: now_ms,
            asked_ms: now_ms,
            is_behind: false,
            saved: (0, 0),
        }
    }

    /// Look after the list for as long as the session is at work.
    pub async fn keep(mut self) {
        let mut grew = self.cx.journal.follow();
        loop {
            grew.borrow_and_update();
            if let Err(error) = self.look().await {
                tracing::error!(%error, "the list is not looked after any more");
                return;
            }
            let left = self.time_left();
            let time = async {
                match left {
                    Some(left) => tokio::time::sleep(left).await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                () = time => {}
                changed = grew.changed() => if changed.is_err() { return },
            }
        }
    }

    /// Until something changes by time; `None` while nothing does.
    fn time_left(&self) -> Option<Duration> {
        let now = now_ms();
        let (due, is_open) = self.cx.journal.list(|list| {
            let due = list.at(now).due_ms();
            (due, list.quiet_since().is_some())
        });
        let tick = (is_open || self.is_behind).then_some(TICK_MS);
        let due = due.map(|due| due.saturating_sub(now).max(1));
        let save = self
            .is_unsaved()
            .then(|| (self.saved.1 + SAVE_MS).saturating_sub(now).max(1));
        let all = due.into_iter().chain(tick).chain(save);
        all.min().map(Duration::from_millis)
    }

    fn is_unsaved(&self) -> bool {
        self.cx.journal.list(List::seq) != self.saved.0
    }

    /// Write the copy of the list, beside everything else. Without it the log is read, so nothing
    /// depends on it.
    async fn save(&mut self, now: u64) {
        if !self.is_unsaved() || now < self.saved.1 + SAVE_MS {
            return;
        }
        let written = self.cx.blocking(|cx| {
            let journal = &cx.journal;
            let (bytes, seq) = journal.saved().map_err(|error| error.to_string())?;
            let dir = log::dir_of(journal.home(), &journal.opened().id);
            let file = saved::file(&dir.map_err(|error| error.to_string())?);
            let text = String::from_utf8_lossy(&bytes);
            write_text_atomic(&file, &text, 0o600).map_err(|error| error.to_string())?;
            Ok::<u64, String>(seq)
        });
        match written.await {
            Ok(seq) => self.saved = (seq, now),
            Err(error) => {
                tracing::warn!(error, "the copy of the list was not written");
                self.saved.1 = now;
            }
        }
    }

    async fn look(&mut self) -> Result<(), LogError> {
        let now = now_ms();
        self.was_asleep(now)?;
        self.is_late(now)?;
        self.has_heirs().await?;
        self.forward().await;
        self.save(now).await;
        if now.saturating_sub(self.asked_ms) >= IDLE_MS {
            self.asked_ms = now;
            self.are_alive(now).await?;
        }
        Ok(())
    }

    /// The clock went further than this could have slept: the machine did not work meanwhile.
    fn was_asleep(&mut self, now: u64) -> Result<(), LogError> {
        let passed = now.saturating_sub(self.looked_ms);
        self.looked_ms = now;
        let is_open = self.cx.journal.list(|list| list.quiet_since().is_some());
        if !is_open {
            return Ok(());
        }
        tell_away(&self.cx.journal, passed.saturating_sub(TICK_MS))
    }

    fn is_late(&self, now: u64) -> Result<(), LogError> {
        let late = self.cx.journal.list(|list| {
            let late = list.at(now).late();
            late.map(|(item, spent_ms)| (item.id.clone(), spent_ms))
        });
        let Some((item, spent_ms)) = late else {
            return Ok(());
        };
        let notice = ListChange::Noticed(Notice::Late { spent_ms });
        self.say(&item, notice, Some(Author::Harness))
    }

    /// What was refused was overtaken by something else that happened.
    fn say(&self, item: &ItemId, change: ListChange, by: Option<Author>) -> Result<(), LogError> {
        match self.cx.journal.say_of(item, change, by) {
            Ok(()) | Err(Unlisted::Refused(_)) => Ok(()),
            Err(Unlisted::Log(error)) => Err(error),
        }
    }
}
