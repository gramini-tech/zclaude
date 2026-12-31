//! What a worker that ended in the middle left open is settled by the next one.

use serde_json::Value;

use super::{crew, facts, team, tools, wake};
use crate::session::ask::Ask;
use crate::session::block::Block;
use crate::session::event::{Body, Event, Fault, RunEnd, TurnEnd};
use crate::session::ids::{CallId, PileId, SessionId};
use crate::session::journal::{Journal, Unlisted};
use crate::session::list::Failure;
use crate::session::log::{self, LogError};
use crate::session::reading::live;

/// Starts in a row that ended inside a command before the turn is given up.
const CRASHES: usize = 3;

/// What the worker before this one left.
pub(super) struct Left {
    /// The children that it was starting.
    pub cut: Vec<SessionId>,
    /// The turn was given up: a command that ends its worker each time would otherwise do so for
    /// ever.
    pub gave_up: bool,
    /// The question that it stood still for: that one stays open, and the call that asked it gets
    /// the answer.
    pub open: Option<(CallId, Ask)>,
}

/// Settle it, so that the session can go on.
pub(super) fn take_up(journal: &Journal) -> Result<Left, LogError> {
    crew::keeper::was_away(journal)?;
    let cut = team::cut_short(journal)?;
    let open = tools::ask::left_open(journal, &live(&journal.events()?));
    // Whoever waited for any other answer is gone.
    journal.void_all_but(open.as_ref().map(|(_, ask)| &ask.id))?;
    let gave_up = settle(journal, open.as_ref().map(|(call, _)| call))?;
    Ok(Left { cut, gave_up, open })
}

/// End what was under way, but for the call that `waits`; whether the turn was given up.
fn settle(journal: &Journal, waits: Option<&CallId>) -> Result<bool, LogError> {
    if journal.is_folding() {
        journal.append(Body::Folding { off: true })?;
    }
    end_unseen(journal)?;
    let is_lost = has_lost(journal, waits)?;
    let gives_up = is_lost && waits.is_none() && crashes(journal)? >= CRASHES;
    if gives_up {
        give_up(journal)?;
    }
    Ok(gives_up)
}

/// End what ran beside the turn: background commands, and what a child was commanded to do.
fn end_unseen(journal: &Journal) -> Result<(), LogError> {
    let events = journal.events()?;
    let events = live(&events);
    tools::task::command::cut_short(journal, &events)?;
    in_background(&events).iter().try_for_each(|pile| {
        let text = format!(
            "The background command #{pile} was ended together with the session, before it was done. What it had printed is kept."
        );
        let told = facts::tell(&facts::job(pile), Value::Bool(true), text, None);
        journal.append(told).map(drop)
    })
}

/// Whether calls were cut short; each ends so.
fn has_lost(journal: &Journal, waits: Option<&CallId>) -> Result<bool, LogError> {
    let mut lost = journal.running();
    lost.retain(|call| waits != Some(call));
    let is_lost = !lost.is_empty();
    for call in lost {
        journal.append(Body::Ran {
            call,
            how: RunEnd::Unknown,
            shown: vec![Block::text("Interrupted.")],
            full: None,
            touched: vec![],
        })?;
    }
    Ok(is_lost)
}

/// How many commands in a row, up to the last, ended with their worker.
fn crashes(journal: &Journal) -> Result<usize, LogError> {
    let events = log::read(journal.home(), &journal.opened().id, 0)?;
    let ends = events.iter().rev().filter_map(|event| match &event.body {
        Body::Ran { how, .. } => Some(*how == RunEnd::Unknown),
        Body::Ended { .. } => Some(false),
        _ => None,
    });
    Ok(ends.take_while(|is_lost| *is_lost).count())
}

fn give_up(journal: &Journal) -> Result<(), LogError> {
    let how = TurnEnd::Failed(
        Fault::new("The session ended three times in the middle of a command.")
            .with_next("Look at what that command does before you go on."),
    );
    // Refused where nothing was begun: then there is nothing to say of the list.
    if let Err(Unlisted::Log(error)) = journal.fail(Failure::Crashed) {
        return Err(error);
    }
    journal.end(None, how.clone())?;
    wake::settle(journal, &how, true)
}

/// The background commands whose end the model has not been told.
pub(super) fn in_background(events: &[&Event]) -> Vec<PileId> {
    let mut running: Vec<PileId> = Vec::new();
    for event in events {
        match &event.body {
            Body::Ran { shown, .. } => {
                for block in shown {
                    if let Block::Output { pile, exit, .. } = block {
                        running.retain(|p| p != pile);
                        if exit.is_none() {
                            running.push(pile.clone());
                        }
                    }
                }
            }
            Body::Told { key, .. } => running.retain(|pile| *key != facts::job(pile)),
            _ => {}
        }
    }
    running
}
