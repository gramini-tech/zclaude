//! Wakes: what the session asked to be told later is said when it is due. A command that has to
//! succeed first is run without a model. What is due is worked out from the log, and said under
//! the wake's own id, so it comes once, also after a restart; one that was missed comes late.

use std::collections::BTreeMap;
use std::time::Duration;

use super::cancel::{Cancel, WhileHeld};
use super::facts;
use super::tools::Cx;
use super::tools::shell::quietly;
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

#[must_use]
pub fn now_ms() -> u64 {
    crate::model::time::now_ms().unsigned_abs()
}

/// A stretch of time as it is said.
#[must_use]
pub fn span(ms: u64) -> String {
    match ms / 1000 {
        s if s < 120 => format!("{s} s"),
        s if s < 2 * 3600 => format!("{} min", s / 60),
        s if s < 2 * 86_400 => format!("{} h", s / 3600),
        s => format!("{} days", s / 86_400),
    }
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
            if !self.cx.journal.laters().contains(&later) {
                continue;
            }
            self.cx.journal.append(Body::Said {
                id: later.id.clone(),
                by: Author::Harness,
                content: vec![Block::text(words)],
            })?;
            said = true;
        }
        Ok(said)
    }

    /// What is said for a wake; `None` when its check wants more time.
    async fn words(&mut self, later: &Later) -> Option<String> {
        let (id, prompt) = (&later.id, &later.prompt);
        if is_for_room(later) {
            return Some(prompt.clone());
        }
        let Some(check) = &later.check else {
            let late = now_ms().saturating_sub(later.due_ms);
            let late = if late < LATE_MS {
                String::new()
            } else {
                format!(", {} late", span(late))
            };
            return Some(format!(
                "The wake {id} that you set has come{late}: {prompt}"
            ));
        };
        let (is_ok, output) = self.check(check).await;
        let output = match output.trim() {
            "" => "It printed nothing.".to_owned(),
            text => format!("It printed:\n{text}"),
        };
        if is_ok {
            return Some(format!(
                "The check of the wake {id} that you set has succeeded: {prompt}\n\n{output}"
            ));
        }
        if now_ms() >= later.due_ms + CHECKS_MS {
            return Some(format!(
                "The check of the wake {id} that you set (`{check}`) has not succeeded in a day and is not run any more. It was for this: {prompt}\n\n{output}"
            ));
        }
        let every = later.every_ms.unwrap_or(CHECKS_MS);
        self.again.insert(id.clone(), now_ms() + every);
        None
    }

    /// Whether a check succeeds now. Whatever is said meanwhile goes first.
    async fn check(&self, command: &str) -> (bool, String) {
        let cancel = Cancel::default();
        let cx = Cx {
            cancel: cancel.clone(),
            ..self.cx.clone()
        };
        let _held = WhileHeld(cancel.clone());
        let command = command.to_owned();
        let mut running = tokio::task::spawn_blocking(move || quietly(&command, CHECK, &cx));
        let mut grew = self.cx.journal.follow();
        let done = loop {
            tokio::select! {
                done = &mut running => break done,
                more = grew.changed() => {
                    if more.is_err() || !self.cx.journal.unanswered().is_empty() {
                        cancel.cancel();
                        break (&mut running).await;
                    }
                }
            }
        };
        done.unwrap_or_else(|error| (false, error.to_string()))
    }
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
pub fn for_room(journal: &Journal, how: &mut TurnEnd) -> Result<(), LogError> {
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
    let events = journal.events()?;
    let laters = events.iter().filter(|e| matches!(e.body, Body::Later(_)));
    journal.append(Body::Later(Later {
        id: ItemId(format!("{ROOM}{}", laters.count() + 1)),
        due_ms,
        prompt: "An account may have room again. Go on with the work from where it stopped."
            .to_owned(),
        check: None,
        every_ms: None,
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
