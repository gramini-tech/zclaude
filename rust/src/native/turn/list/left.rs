//! What the list still holds when there is nothing left to do now, and what is told of it.

use std::collections::BTreeSet;

use super::super::Loop;
use super::Track;
use crate::native::gate::mode::Mode;
use crate::native::wake::now_ms;
use crate::session::event::{Body, Event, TurnEnd};
use crate::session::ids::ItemId;
use crate::session::list::{Item, List, Moment, Notice, Owner, State};
use crate::session::log::LogError;

/// Lines of what is ready, when the model is sent back to it.
const LINES: usize = 8;
/// So often in a row it is sent back to a list that has not changed since.
const SENT: u32 = 2;
/// What a child is told when it is sent back after it has answered.
const WHOLE: &str = " Only your last message reaches whoever started you: what you have said until now belongs into it too.";

impl Loop {
    /// Whether the model is sent back because something on its list is ready.
    pub(in crate::native::turn) async fn has_more(
        &self,
        track: &mut Track,
    ) -> Result<bool, LogError> {
        if self.cx.gate.mode() == Mode::Plan {
            return Ok(false);
        }
        let stopped = last_stop(&self.journal.history().await?);
        let (lines, ids, seq) = self.journal.list(|list| ready(list, stopped, track));
        track.ready = ids;
        if track.sent.1 != seq {
            track.sent = (0, seq);
        }
        if lines.is_empty() || track.sent.0 >= SENT {
            return Ok(false);
        }
        track.sent.0 += 1;
        let is_childs = self.journal.opened().parent.is_some();
        let whole = if is_childs { WHOLE } else { "" };
        self.tell("ready", &format!(
            "Your list is not done. Ready, the first first:\n{}\nGo on with it. What is done already: say `done` with what shows it. What you cannot do: `fail` it, or `hold` it with what is in the way. What nobody needs: `cancel` it.{whole}",
            lines.join("\n")
        ))?;
        Ok(true)
    }

    /// Whether something of its own can be begun that could not when the turn came to rest.
    pub(in crate::native::turn) fn is_free_again(
        &self,
        track: &mut Track,
    ) -> Result<bool, LogError> {
        let (lines, ids) = self.journal.list(|list| {
            let moment = list.at(now_ms());
            let queue = moment.queue().into_iter();
            let new: Vec<&Item> = queue
                .filter(|item| !track.ready.contains(&item.id))
                .collect();
            let lines: Vec<String> = new.iter().map(|item| moment.line(item)).collect();
            let ids: Vec<ItemId> = new.iter().map(|item| item.id.clone()).collect();
            (lines, ids)
        });
        if lines.is_empty() || self.cx.past.is_off() || self.cx.gate.mode() == Mode::Plan {
            return Ok(false);
        }
        track.ready.extend(ids);
        let text = format!(
            "Nothing is in the way of this any more:\n{}",
            lines.join("\n")
        );
        self.tell("free", &text)?;
        Ok(true)
    }
}

/// The last time that somebody stopped the work: what was on the list then is not taken up again
/// unasked.
fn last_stop(events: &[Event]) -> u64 {
    let mut ends = events.iter().rev();
    let last = ends.find(|event| {
        matches!(
            event.body,
            Body::Ended {
                how: TurnEnd::Stopped,
                ..
            }
        )
    });
    last.map_or(0, |event| event.seq)
}

/// The lines of what this session is to go on with, the ids of all that it could, and the list's last
/// event. An answer has completed some, and of one whose check fails the model was told already.
fn ready(list: &List, stopped: u64, track: &Track) -> (Vec<String>, BTreeSet<ItemId>, u64) {
    let moment: Moment<'_> = list.at(now_ms());
    let queue = moment.queue();
    let ids = queue.iter().map(|item| item.id.clone()).collect();
    let queue = queue.into_iter().filter(|item| {
        let is_wanted = item.moved.max(item.added) > stopped;
        is_wanted && !track.answered.contains(&item.id) && !track.failed.contains_key(&item.id)
    });
    let queue: Vec<&Item> = queue.collect();
    let mut lines: Vec<String> = queue
        .iter()
        .take(LINES)
        .map(|item| moment.line(item))
        .collect();
    if queue.len() > LINES {
        lines.push(format!("and {} more", queue.len() - LINES));
    }
    (lines, ids, list.seq())
}

/// Whether something urgent of somebody else stops this session, and nothing of its own serves it.
pub(in crate::native::turn) fn stands_still(list: &List) -> bool {
    let moment = list.at(now_ms());
    let is_theirs = moment
        .emergency()
        .is_some_and(|item| item.owner == Owner::Team);
    is_theirs && moment.queue().is_empty()
}

/// How an item stands, as it is remembered that whoever leads was told of it.
pub(in crate::native::turn) fn mark(item: &Item, state: &State) -> String {
    match item.notice {
        // Told again when the time has doubled.
        Some(Notice::Late { spent_ms }) if *state == State::TimedOut => {
            format!("{} {spent_ms}", state.word())
        }
        _ => format!("{} {}", state.word(), item.moved),
    }
}
