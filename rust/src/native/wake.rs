//! Wakes: what the session asked to be told later is said when it is due. A command that has to
//! succeed first is run without a model. What is due is worked out from the log, and said under
//! the wake's own id, so it comes once, also after a restart; one that was missed comes late.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use super::cancel::Cancel;
use super::facts;
use super::tools::Cx;
use super::tools::shell::{Came, quietly};
use crate::model::rhythm::Rhythm;
use crate::session::block::Block;
use crate::session::event::{Author, Body, Later, TurnEnd, WakeResult};
use crate::session::ids::ItemId;
use crate::session::journal::Journal;
use crate::session::log::LogError;

/// The longest sleep: a clock that was set, or a machine that slept, is noticed after this.
const LOOK: Duration = Duration::from_secs(30);
/// A check that takes longer has not succeeded.
const CHECK: Duration = Duration::from_secs(60);
/// A check that has not succeeded for this long wakes the model all the same.
const CHECKS_MS: u64 = 24 * 3600 * 1000;
/// From here on a wake says that it is late.
const LATE_MS: u64 = 2 * 60 * 1000;

pub use crate::model::time::span;

#[must_use]
pub fn now_ms() -> u64 {
    crate::model::time::now_ms().unsigned_abs()
}

pub struct Wakes {
    cx: Cx,
    /// When a check that did not succeed is run again.
    again: BTreeMap<ItemId, u64>,
}

impl Wakes {
    #[must_use]
    pub fn new(cx: Cx) -> Self {
        Self {
            cx,
            again: BTreeMap::new(),
        }
    }

    fn at_ms(&self, later: &Later) -> u64 {
        let again = self.again.get(&later.id).copied();
        again.unwrap_or(later.due_ms)
    }

    /// Returns once there is one to look at.
    pub async fn due(&self) {
        // Followed before the first look: a wake that is set while nothing is waited for, as going
        // back does it, is seen as well.
        let mut grew = self.cx.journal.follow();
        loop {
            let laters = self.cx.journal.laters();
            let next = laters.iter().map(|later| self.at_ms(later)).min();
            let left = next.map(|at| Duration::from_millis(at.saturating_sub(now_ms())));
            if left.is_some_and(|left| left.is_zero()) {
                return;
            }
            let time = async {
                match left {
                    Some(left) => tokio::time::sleep(left.min(LOOK)).await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                () = time => {}
                changed = grew.changed() => if changed.is_err() {
                    return std::future::pending().await;
                },
            }
        }
    }

    /// Say what is due now, all of it for one turn. Whether there was anything.
    pub async fn say(&mut self) -> Result<bool, LogError> {
        let mut said = false;
        let laters = self.cx.journal.laters();
        self.again
            .retain(|id, _| laters.iter().any(|later| later.id == *id));
        for later in laters {
            if self.at_ms(&later) > now_ms() {
                continue;
            }
            let Some(words) = self.words(&later).await else {
                continue;
            };
            // It may have been called off while its check ran.
            let laters = self.cx.journal.laters();
            if !laters.contains(&later) {
                continue;
            }
            // Before this one is said: what breaks off between the two leaves the next one set.
            let next = following(&later).filter(|next| laters.iter().all(|l| l.id != next.id));
            if let Some(next) = next {
                self.cx.journal.append(Body::Later(next))?;
            }
            self.cx.journal.append(Body::Said {
                id: later.id.clone(),
                by: Author::Harness,
                content: words.into_iter().map(Block::text).collect(),
            })?;
            said = true;
        }
        Ok(said)
    }

    /// What is said for a wake, its prompt from the second line on, and what its check printed;
    /// `None` when the check wants more time.
    async fn words(&mut self, later: &Later) -> Option<Vec<String>> {
        let (id, prompt) = (&later.id, later.prompt.clone());
        if is_for_room(later) {
            return Some(vec![prompt]);
        }
        let again = coming_again(later);
        let Some(check) = &later.check else {
            let come = format!(
                "The wake {id} that you set has come{}{again}:\n",
                late(later)
            );
            return Some(vec![come + &prompt]);
        };
        let (is_ok, output) = self.check(check).await;
        let output = match output.trim() {
            "" => "It printed nothing.".to_owned(),
            text => format!("It printed:\n{text}"),
        };
        if is_ok {
            let come = format!("The check of the wake {id} that you set has succeeded{again}:\n");
            return Some(vec![come + &prompt, output]);
        }
        let ends_ms = later.again.as_ref().map(|again| again.until_ms);
        let ends_ms = ends_ms.unwrap_or(later.due_ms + CHECKS_MS);
        if now_ms() < ends_ms {
            let every = || Some(now_ms() + later.every_ms?);
            let next = next_ms(later).or_else(every);
            self.again.insert(id.clone(), next.unwrap_or(ends_ms));
            return None;
        }
        let long = span(ends_ms.saturating_sub(later.due_ms));
        let over = format!(
            "The check of the wake {id} that you set (`{check}`) has not succeeded in {long} and is not run any more. It was for this:\n"
        );
        Some(vec![over + &prompt, output])
    }

    /// Whether a check succeeds now. Whatever is said meanwhile goes first, and stops it.
    async fn check(&self, command: &str) -> (bool, String) {
        let cx = Cx {
            // Nobody's turn runs.
            cancel: Cancel::default(),
            ..self.cx.clone()
        };
        let mut grew = cx.journal.follow();
        let spoken_to =
            async { while cx.journal.unanswered().is_empty() && grew.changed().await.is_ok() {} };
        tokio::select! {
            (came, printed) = quietly(command, CHECK, &cx) => (came == Came::Passed, printed),
            () = spoken_to => (false, String::new()),
        }
    }
}

/// By how much a wake is late, where that is worth a word.
fn late(later: &Later) -> String {
    let late = now_ms().saturating_sub(later.due_ms);
    if late < LATE_MS {
        String::new()
    } else {
        format!(", {} late", span(late))
    }
}

/// When a wake that comes again is due after now.
fn next_ms(later: &Later) -> Option<u64> {
    let rhythm = Rhythm::of(&later.again.as_ref()?.every).ok()?;
    rhythm.next_ms(now_ms())
}

/// The wake that comes after this one, under a name that follows from its own.
fn following(later: &Later) -> Option<Later> {
    let until_ms = later.again.as_ref()?.until_ms;
    let due_ms = next_ms(later).filter(|due| *due <= until_ms)?;
    let series = later.series();
    let count = later.id.as_str().strip_prefix(series)?;
    let count: usize = count.trim_start_matches('.').parse().unwrap_or(1);
    Some(Later {
        id: ItemId(format!("{series}.{}", count + 1)),
        due_ms,
        ..later.clone()
    })
}

/// Whether it comes again, as it is said.
fn coming_again(later: &Later) -> String {
    let Some(again) = &later.again else {
        return String::new();
    };
    let next = following(later).map_or_else(
        || "for the last time; set it again if the user still wants it".to_owned(),
        |next| {
            let at = crate::model::time::local_clock(next.due_ms, now_ms());
            format!(
                "again at {at}; `drop` {} once nothing is left to do",
                later.series()
            )
        },
    );
    format!(" (every {}, {next})", again.every)
}

/// A turn has ended: what came of the wakes in it. `did`: whether it called anything.
pub fn settle(journal: &Journal, how: &TurnEnd, did: bool) -> Result<(), LogError> {
    let woken = journal.woken();
    if woken.is_empty() {
        return Ok(());
    }
    let result = match how {
        TurnEnd::Done if !journal.now().asks.is_empty() => WakeResult::NeedsYou,
        TurnEnd::Done if journal.is_waiting_for_a_wake() => WakeResult::Progress,
        TurnEnd::Done if !did => WakeResult::Nothing,
        TurnEnd::Done => WakeResult::Done,
        TurnEnd::Failed(fault) if fault.again_ms.is_some() => WakeResult::Nothing,
        TurnEnd::Stopped | TurnEnd::Refused | TurnEnd::Failed(_) => WakeResult::Blocked,
    };
    for (later, late_ms) in woken {
        journal.append(Body::Woke {
            later,
            late_ms,
            result,
        })?;
    }
    Ok(())
}

/// The names of the wakes that a session sets for itself when no account has room for it.
const ROOM: &str = "room";

fn is_for_room(later: &Later) -> bool {
    later.id.as_str().starts_with(ROOM)
}

/// A turn ends as `how`: one that no account had room for goes on by itself once one may have it,
/// and any other end leaves nothing to wait for. A child's is over: its parent has the answer.
pub async fn for_room(journal: &Arc<Journal>, how: &mut TurnEnd) -> Result<(), LogError> {
    for later in journal.laters().iter().filter(|later| is_for_room(later)) {
        journal.append(Body::Woke {
            later: later.id.clone(),
            late_ms: 0,
            result: WakeResult::Dropped,
        })?;
    }
    let TurnEnd::Failed(fault) = how else {
        return Ok(());
    };
    let Some(due_ms) = fault.again_ms.filter(|_| journal.opened().parent.is_none()) else {
        return Ok(());
    };
    fault.next = format!(
        "It goes on by itself at {}, when an account may have room again. Stop calls that off.",
        crate::model::time::local_clock(due_ms, now_ms())
    );
    let events = journal.history().await?;
    let laters = events.iter().filter(|e| matches!(e.body, Body::Later(_)));
    journal.append(Body::Later(Later {
        id: ItemId(format!("{ROOM}{}", laters.count() + 1)),
        due_ms,
        prompt: "An account may have room again. Go on with the work from where it stopped."
            .to_owned(),
        check: None,
        every_ms: None,
        again: None,
    }))?;
    Ok(())
}

/// Call off those of the wakes to come that `which` names, and let the model know why.
pub fn call_off(
    journal: &Journal,
    which: impl Fn(&Later) -> bool,
    why: &str,
) -> Result<(), LogError> {
    let mut laters = journal.laters();
    laters.retain(|later| which(later));
    let names: Vec<&str> = laters.iter().map(|later| later.id.as_str()).collect();
    if names.is_empty() {
        return Ok(());
    }
    let text = format!(
        "{why}, and with it the wakes to come: {}.",
        names.join(", ")
    );
    for later in &laters {
        journal.append(Body::Woke {
            later: later.id.clone(),
            late_ms: 0,
            result: WakeResult::Dropped,
        })?;
    }
    let told = facts::tell("later", serde_json::Value::Null, text, None);
    journal.append(told).map(|_| ())
}
