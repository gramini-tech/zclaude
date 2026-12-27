//! What the list still holds when there is nothing left to do now, and what is told of it.

use std::collections::BTreeSet;

use super::super::Loop;
use super::{Track, check_of, own_of, written};
use crate::native::gate::mode::Mode;
use crate::native::opinion::Work;
use crate::native::tools::list::evidence::answered;
use crate::native::wake::now_ms;
use crate::session::event::{Author, Body, Event, Level, TurnEnd};
use crate::session::ids::{CallId, ItemId};
use crate::session::journal::Proof;
use crate::session::list::{How, Item, List, ListChange, Moment, Notice, Owner, Stage, State};
use crate::session::log::LogError;

/// Lines of what is ready, when the model is sent back to it.
const LINES: usize = 8;
/// So often in a row it is sent back to a list that has not changed since.
const SENT: u32 = 2;

/// What whoever leads has given, and what no command shows: its owner's answer completes it.
fn is_for_an_answer(item: &Item) -> bool {
    matches!(item.by, Some(Author::Session { .. })) && check_of(item).is_none()
}

impl Loop {
    /// The last reply answers what was asked: such items need no word of the model.
    pub(in crate::native::turn) async fn answers(&self) -> Result<(), LogError> {
        let asked: Vec<ItemId> = self.journal.list(|list| {
            let open = own_of(list);
            let open = open.filter(|item| item.is_open() && item.add.is_question());
            open.map(|item| item.id.clone()).collect()
        });
        for id in asked {
            let of = id.clone();
            let look = move |work: &Work<'_>| answered(work, &of).ok();
            let seen = self.cx.blocking(move |cx| cx.past.judge(cx, look)).await;
            let Some((evidence, level)) = seen.flatten() else {
                continue;
            };
            let proof = Proof {
                done: ListChange::Done { evidence, level },
                by: Some(How::Answer),
                shown: "answered".to_owned(),
            };
            written(self.journal.prove(&id, proof))?;
        }
        Ok(())
    }

    /// A child's answer completes what it was given and no command shows: whoever leads looks at
    /// it and verifies it.
    pub(in crate::native::turn) fn is_answered(&self) -> Result<(), LogError> {
        let given: Vec<ItemId> = self.journal.list(|list| {
            let own = own_of(list);
            let given = own.enumerate().filter(|(at, item)| {
                let is_begun = item.stage == Stage::Going || (*at == 0 && item.stage == Stage::New);
                is_begun && is_for_an_answer(item)
            });
            given.map(|(_, item)| item.id.clone()).collect()
        });
        for id in given {
            let proof = Proof {
                done: ListChange::Done {
                    evidence: CallId("answer".to_owned()),
                    level: Level::Observed,
                },
                by: None,
                shown: String::new(),
            };
            written(self.journal.prove(&id, proof))?;
        }
        Ok(())
    }

    /// Whether the model is sent back because something on its list is ready.
    pub(in crate::native::turn) async fn has_more(
        &self,
        track: &mut Track,
    ) -> Result<bool, LogError> {
        if self.cx.gate.mode() == Mode::Plan {
            return Ok(false);
        }
        let stopped = last_stop(&self.journal.history().await?);
        let (lines, ids, seq) = self.journal.list(|list| ready(list, stopped));
        if track.sent.1 != seq {
            track.sent = (0, seq);
        }
        if lines.is_empty() || track.sent.0 >= SENT {
            return Ok(false);
        }
        track.sent.0 += 1;
        track.ready = ids;
        self.tell("ready", &format!(
            "Your list is not done. Ready, the first first:\n{}\nGo on with it. What is done already: say `done` with what shows it. What you cannot do: `fail` it, or `hold` it with what is in the way. What nobody needs: `cancel` it.",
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
        if lines.is_empty() || self.cx.past.is_off() {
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

/// The lines of what this session can go on with, their ids, and the list's last event.
fn ready(list: &List, stopped: u64) -> (Vec<String>, BTreeSet<ItemId>, u64) {
    let moment: Moment<'_> = list.at(now_ms());
    let queue = moment.queue().into_iter().filter(|item| {
        let is_wanted = item.moved.max(item.added) > stopped;
        is_wanted && !(is_for_an_answer(item) && item.stage == Stage::Going)
    });
    let first = own_of(list).next().map(|item| &item.id);
    let queue: Vec<&Item> = queue
        .filter(|item| !(is_for_an_answer(item) && Some(&item.id) == first))
        .collect();
    let ids = queue.iter().map(|item| item.id.clone()).collect();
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
