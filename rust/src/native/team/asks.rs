//! What a child could not decide: who may, and how whoever leads it is told.

use super::Answer;
use crate::native::crew::person::DONE;
use crate::session::ask::{Ask, FieldKind, Stops, Want};
use crate::session::block::{Block, say_all};
use crate::session::event::Event;
use crate::session::ids::{ItemId, SessionId};
use crate::session::reading::{Glance, Reading as _};

/// What it chose without being told to, and what it still asks: its own words may leave that out.
pub(super) fn undecided(glance: &Glance) -> Option<String> {
    let now = glance.out();
    let chose = now.assumed.iter().map(|one| {
        format!(
            "- It asked \"{}\" and went on with: {}.",
            one.ask.title,
            one.ask.say(&one.value)
        )
    });
    let open = now
        .asks
        .iter()
        .map(|open| format!("- It still asks: {}", open.ask.title));
    let lines: Vec<String> = chose.chain(open).collect();
    (!lines.is_empty()).then(|| format!("What it left to others:\n{}", lines.join("\n")))
}

/// What a child asks that another session may decide, each once: a permission is the user's to give,
/// and with what can be undone it has gone on.
#[must_use]
pub fn questions(child: &SessionId, name: &str, events: &[&Event]) -> Vec<Answer> {
    let now = Glance::of(events.iter().copied()).out();
    let asks = now.asks.into_iter().map(|open| open.ask);
    asks.filter(|ask| is_for_a_session(ask) && !ask.undoable)
        .map(|ask| Answer {
            id: ItemId::of_question(child, &ask.id),
            content: vec![Block::text(question(child, name, &ask))],
        })
        .collect()
}

/// Whether a session may answer this. Nothing secret goes through a model.
#[must_use]
pub fn is_for_a_session(ask: &Ask) -> bool {
    if ask.id.0.starts_with(DONE) {
        return false;
    }
    match &ask.want {
        Want::Form { fields } => fields.iter().all(|f| !matches!(f.is, FieldKind::Secret)),
        Want::Text => true,
        Want::Permit { .. } | Want::Other(_) => false,
    }
}

fn question(child: &SessionId, called: &str, ask: &Ask) -> String {
    let meanwhile = if ask.stops == Stops::All {
        "waits for the answer"
    } else {
        "goes on with its other work"
    };
    let mut lines = vec![format!(
        "The child {called} asks, and {meanwhile}: {}",
        ask.title
    )];
    lines.extend(Some(say_all(&ask.why)).filter(|why| !why.is_empty()));
    let options = match &ask.want {
        Want::Form { fields } => fields.as_slice(),
        _ => &[],
    };
    for field in options {
        if let FieldKind::Choice { options, .. } = &field.is {
            lines.extend(options.iter().map(|o| match o.help.as_str() {
                "" => format!("- {}", o.label),
                help => format!("- {}: {help}", o.label),
            }));
        }
    }
    let own = ask.recommended.as_ref().map(|value| ask.say(value));
    lines.extend(own.map(|own| format!("It would choose: {own}")));
    let name = ItemId::of_question(child, &ask.id);
    lines.push(format!("The user sees this question too, and the first answer counts. If their words to you or the work settle it, give the answer with `task` {{\"answer\": {{\"question\": \"{name}\", \"text\": ...}}}}. If only they can decide, leave it to them."));
    lines.join("\n")
}
