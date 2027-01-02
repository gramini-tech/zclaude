//! What a child could not decide: who may, and how whoever leads it is told.

use super::Answer;
use crate::model::logger::redact;
use crate::native::crew::person::DONE;
use crate::native::gate::grants::command_in;
use crate::native::mcp::ASKED;
use crate::session::ask::{Ask, FieldKind, Scope, Stops, Want};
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
            content: vec![Block::text(for_lead(child, name, &ask))],
        })
        .collect()
}

/// Whether a session may answer this. Nothing secret goes through a model, and a server that asks
/// the person hears nobody else.
#[must_use]
pub fn is_for_a_session(ask: &Ask) -> bool {
    if [DONE, ASKED].iter().any(|of| ask.id.0.starts_with(of)) {
        return false;
    }
    match &ask.want {
        Want::Form { fields } => fields.iter().all(|f| !matches!(f.is, FieldKind::Secret)),
        Want::Text => true,
        Want::Permit { .. } | Want::Run(_) | Want::Other(_) => false,
    }
}

fn for_lead(child: &SessionId, called: &str, ask: &Ask) -> String {
    let mut lines = question(&format!("The child {called}"), ask);
    let name = ItemId::of_question(child, &ask.id);
    lines.push(format!("The user sees this question too, and the first answer counts. If their words to you or the work settle it, give the answer with `task` {{\"answer\": {{\"question\": \"{name}\", \"text\": ...}}}}. If only they can decide, leave it to them."));
    lines.join("\n")
}

/// The command that a question asks leave for, once, where it is for one command and nothing else.
/// What looks like a secret in it goes to no other session.
#[must_use]
pub fn leave_in(ask: &Ask) -> Option<&str> {
    let Want::Permit { grants } = &ask.want else {
        return None;
    };
    let once = grants.first().filter(|grant| grant.scope == Scope::Once)?;
    let what = once.what.as_str();
    (command_in(what).is_some() && redact(what) == what).then_some(what)
}

/// The words of a question for the session that has started the one that asks, if it may decide.
#[must_use]
pub fn for_starter(ask: &Ask) -> Option<String> {
    let leave = leave_in(ask);
    let is_for_it = leave.is_some() || (is_for_a_session(ask) && !ask.undoable);
    is_for_it.then(|| {
        let mut lines = question("It", ask);
        lines.extend(leave.map(|what| format!("It waits for leave: {what}")));
        lines.join("\n")
    })
}

/// What `who` asks, with what led to it, the choices and its own.
fn question(who: &str, ask: &Ask) -> Vec<String> {
    let meanwhile = if ask.stops == Stops::All {
        "waits for the answer"
    } else {
        "goes on with its other work"
    };
    let mut lines = vec![format!("{who} asks, and {meanwhile}: {}", ask.title)];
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
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::ask::Grant;
    use crate::session::ids::AskId;

    #[test]
    fn a_starter_is_asked_for_leave_for_one_command_and_for_nothing_wider() {
        let permit = |what: &str, scope: Scope| {
            let label = "Allow".to_owned();
            let grants = vec![Grant {
                label,
                what: what.to_owned(),
                scope,
            }];
            Ask::new("k".into(), "Run it?", Want::Permit { grants })
        };
        let one = permit("Run outside the fence: ./build\n./count", Scope::Once);
        let words = for_starter(&one).unwrap();
        assert!(
            words.starts_with("It asks, and waits for the answer: Run it?")
                && words.ends_with("It waits for leave: Run outside the fence: ./build\n./count"),
            "{words}"
        );
        for (what, scope) in [
            ("Run: ./build", Scope::Session),
            ("Run: ./build\nRun: ./count", Scope::Once),
            ("Run: ./build\nUse Bash", Scope::Once),
            ("Change files in /etc", Scope::Once),
            ("Run: ./login 'Bearer abcdefgh1234'", Scope::Once),
        ] {
            assert_eq!(for_starter(&permit(what, scope)), None, "{what}");
        }
        let text = |undoable| Ask {
            undoable,
            ..Ask::new("k".into(), "Which?", Want::Text)
        };
        assert!(for_starter(&text(false)).is_some());
        assert_eq!(for_starter(&text(true)), None, "it goes on by itself");
        let of_a_server = Ask {
            id: AskId(format!("{ASKED}1")),
            ..text(false)
        };
        assert_eq!(for_starter(&of_a_server), None);
    }
}
