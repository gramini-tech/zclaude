//! Back to an earlier point of the conversation, with the files as they were then.

use serde_json::Value;

use super::tools::Cx;
use super::{facts, team, undo, wake};
use crate::session::event::{Author, Body, Event, Later};
use crate::session::ids::SessionId;
use crate::session::log::LogError;
use crate::session::order::Refused;
use crate::session::reading::live;

/// Go back to before event `at`: a prompt of the person's, or an earlier going back. `is_wished`:
/// the window is about to be folded.
pub(super) fn to(cx: &Cx, is_wished: bool, at: u64) -> Result<(), Refused> {
    let invalid = |error: LogError| Refused::Invalid(error.to_string());
    if !cx.journal.unanswered().is_empty() || is_wished {
        return Err(Refused::Invalid(
            "the session is at work: stop it first".to_owned(),
        ));
    }
    let events = cx.journal.events().map_err(invalid)?;
    if !is_point(&events, at) {
        return Err(Refused::Invalid(format!(
            "event {at} is no prompt that this conversation still has"
        )));
    }
    let after = events.partition_point(|event| event.seq < at);
    take_back(cx, at, events.get(after..).unwrap_or_default()).map_err(invalid)
}

fn is_point(events: &[Event], at: u64) -> bool {
    live(events).iter().any(|event| {
        event.seq == at
            && matches!(
                event.body,
                Body::Said {
                    by: Author::Owner { .. },
                    ..
                } | Body::Rewound { .. }
            )
    })
}

fn take_back(cx: &Cx, to: u64, events: &[Event]) -> Result<(), LogError> {
    let journal = &cx.journal;
    let at_work = journal.children_at_work();
    let back = put_back(cx, events);
    let told = (!back.left.is_empty()).then(|| {
        let left = back.left.join("; ");
        let text = format!(
            "The user went back to this point of the conversation. These files could not be put back: {left}."
        );
        facts::tell("rewind", Value::Null, text, None)
    });
    let rewound = Body::Rewound {
        to,
        touched: back.touched,
        left: back.left,
    };
    for body in std::iter::once(rewound).chain(told) {
        journal.append(body)?;
    }
    settle(cx, &at_work)?;
    // One that is set again by this, and long over, would start at once.
    let is_over = |later: &Later| later.due_ms <= wake::now_ms();
    wake::call_off(journal, is_over, "The user went back to this point")
}

/// The files that were changed in this stretch, by the session or by its children.
fn put_back(cx: &Cx, events: &[Event]) -> undo::Back {
    let theirs = team::logs_since(&cx.journal, events);
    let mut changes: Vec<_> = undo::changes(events, &cx.piles).collect();
    for (log, piles) in &theirs.logs {
        changes.extend(undo::changes(log, piles));
    }
    let mut back = undo::back(changes, &cx.cwd, &cx.piles);
    back.left.extend(theirs.unread);
    back
}

/// The children that were at work and are not any more, and those that are again.
fn settle(cx: &Cx, at_work: &[SessionId]) -> Result<(), LogError> {
    let still = cx.journal.children_at_work();
    let gone = at_work.iter().filter(|child| !still.contains(child));
    cx.team.dismiss(&cx.journal, gone.cloned().collect());
    for child in still.iter().filter(|child| !at_work.contains(child)) {
        let why = "what it answered was taken back with the rest. `tell` it to answer again";
        team::call_off(&cx.journal, child, why)?;
    }
    Ok(())
}
