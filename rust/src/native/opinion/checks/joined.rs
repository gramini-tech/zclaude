//! 06.8: parts that each passed their own check are not yet a whole that does. Where several
//! children changed files, something that checks them together has run after the last answer.

use std::collections::BTreeSet;

use super::Note;
use crate::native::opinion::{FIRED, Shows, Wants, Work};
use crate::session::event::{Author, Body, Event, RunEnd};
use crate::session::ids::SessionId;
use crate::session::reading::Glance;

const RULE: &str = "06.8";

/// When something last checked the whole. That it failed is told of by itself.
fn checked(work: &Work<'_>) -> u64 {
    let is_check = |shows: Option<Shows>| shows.is_some_and(|shows| shows >= Shows::Build);
    let has_ended = |how: &RunEnd| matches!(how, RunEnd::Ok | RunEnd::Failed { .. });
    let mut steps = work.steps().iter().rev();
    let last = steps.find(|step| is_check(step.shows()) && has_ended(step.how));
    last.map_or(0, |step| step.seq)
}

/// Whose word an event is, where it is another session's.
const fn speaker(event: &Event) -> Option<&SessionId> {
    match &event.body {
        Body::Said {
            by: Author::Session { session },
            ..
        } => Some(session),
        _ => None,
    }
}

fn is_told(event: &Event) -> bool {
    matches!(&event.body, Body::Told { key, .. } if key.strip_prefix(FIRED) == Some(RULE))
}

/// What two or more children have changed (`has_changed`) and no command has checked together
/// since the last of them answered. Told once for the same answers.
#[must_use]
pub fn unchecked(work: &Work<'_>, has_changed: impl Fn(&SessionId) -> bool) -> Option<Note> {
    let glance = Glance::of(work.events.iter().copied());
    let children = glance.children();
    // Its own parent speaks to it as a session too.
    let child = |event| speaker(event).filter(|id| children.contains_key(*id));
    let checked = checked(work);
    let since = work.events.iter().filter(|event| event.seq > checked);
    let since: Vec<&Event> = since
        .copied()
        .filter(|event| is_told(event) || child(event).is_some())
        .collect();
    // While one is at work the whole is not there yet.
    let is_open = children.values().any(|child| child.at_work);
    if is_open || since.last().is_none_or(|event| is_told(event)) {
        return None;
    }
    let answered: BTreeSet<&SessionId> = since.into_iter().filter_map(child).collect();
    let changed = answered.into_iter().filter(|id| has_changed(id)).count();
    (changed > 1).then(|| {
        let text = format!(
            "{changed} children have changed files here, and nothing has run on the whole since the last one answered. Each check saw its own part only: run now what shows that they work together, and say what it showed; where nothing can show it say so."
        );
        Note::new(RULE, Wants::Change, vec![], text)
    })
}
