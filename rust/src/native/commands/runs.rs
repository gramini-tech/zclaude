//! A command that the person runs themselves, with `!` before it. Nothing judges it and no fence holds
//! it, since it is theirs. They see its output at once; the model is told of it with what it reads
//! next, and answers it unless the settings say `respondToBashCommands: false`. What the session's lead
//! runs here goes through the gate like a command of the model's own, and wakes nobody.

use std::collections::BTreeSet;

use serde_json::{Value, json};

use super::table::{Row, find, split};
use super::{At, Line, Shown};
use crate::model::pool::blocking;
use crate::native::boot::settings::Settings;
use crate::native::facts::tell;
use crate::native::tools::Cx;
use crate::native::tools::shell::{self, Shell};
use crate::session::block::{Block, say_all};
use crate::session::event::{Author, Body, Event, RunEnd};
use crate::session::ids::ItemId;
use crate::session::order::Order;
use crate::session::reading::live;
use crate::session::wired::LED;

/// What the ids of their outputs begin with.
const RAN: &str = "ran.";
/// Before a shell command, as it was asked for.
pub(super) const SHELL: &str = "! ";
/// This much of an output is told; `look` has the rest.
const TOLD_MAX: usize = 16 * 1024;
/// What the model is asked for.
const ANSWER: &str = "The user ran a command themselves; its output is above. Say briefly what matters in it, or go on with the work that it was for.";

pub(super) fn shown_as(order: &Order) -> ItemId {
    ItemId(format!("{RAN}{}", order.id.0))
}

/// Whether an answer is the output of a shell command that the person or the session's lead ran, of
/// which the model is told.
#[must_use]
pub fn is_told(id: &ItemId, asked: &str) -> bool {
    asked.starts_with(SHELL) && [RAN, LED].iter().any(|by| id.0.starts_with(by))
}

/// What the session's lead wants, and the command here that it calls up, if it is one.
pub(super) fn led_by(order: &Order, command: &str) -> (Line, Option<&'static Row>) {
    let command = command.trim();
    let called = split(command).and_then(|(name, rest)| Some((name, rest, find(name)?)));
    let (name, rest, row) = called.map_or(("", command, None), |(name, rest, row)| {
        (name, rest, Some(row))
    });
    let mark = if row.is_some() { "" } else { SHELL };
    let line = Line {
        id: ItemId(format!("{LED}{}", order.id.0)),
        asked: format!("{mark}{command}"),
        name: name.to_owned(),
        rest: rest.to_owned(),
    };
    (line, row)
}

/// Run a command of the session's lead, if the gate lets it.
pub(super) async fn judged(at: &At, line: &Line) -> Shown {
    if line.rest.is_empty() {
        return Err("There is no command.".to_owned());
    }
    let run = json!({ "run": line.rest });
    let done = at.cx.gate.perform(&Shell, None, &run, &at.cx).await;
    match done.how {
        RunEnd::Denied(why) => Err(format!("Not run: {why}")),
        _ => Ok(done.shown),
    }
}

/// Whether the person wants to hear what the model says of it.
async fn is_answered(at: &At) -> bool {
    let places = at.places();
    let says = move || {
        let settings = Settings::read(&places).unwrap_or_default();
        settings.persons("/respondToBashCommands") != Some(&Value::Bool(false))
    };
    blocking(says).await
}

pub(super) async fn run(at: &At, line: &Line) {
    let input = json!({ "run": line.rest, "outside": "the user's own command" });
    let done = shell::run(&input, &at.cx).await;
    at.show(line, Ok(done.shown));
    is_answered(at).await.then(|| has_answered(&at.cx));
}

/// Have the model say something of it.
fn has_answered(cx: &Cx) {
    let said = cx.journal.append(Body::Said {
        id: ItemId::fresh(),
        by: Author::Harness,
        content: vec![Block::text(ANSWER)],
    });
    said.map_or_else(
        |error| tracing::error!(%error, "the model does not hear of the user's command"),
        |_| cx.jobs.wake(),
    );
}

/// What others have run here and the model has not heard of.
pub async fn untold(cx: &Cx) -> Vec<Body> {
    let events = cx.journal.history().await;
    events.map_or_else(|_| Vec::new(), |events| untold_in(&live(&events)))
}

fn untold_in(events: &[&Event]) -> Vec<Body> {
    let told = events.iter().filter_map(|event| match &event.body {
        Body::Told { key, .. } if [RAN, LED].iter().any(|by| key.starts_with(by)) => {
            Some(key.as_str())
        }
        _ => None,
    });
    let told: BTreeSet<&str> = told.collect();
    let ran = events.iter().filter_map(|event| match &event.body {
        Body::Shown { id, asked, blocks } if is_told(id, asked) => Some((id, asked, blocks)),
        _ => None,
    });
    let new = ran.filter(|(id, ..)| !told.contains(id.0.as_str()));
    let words = new.map(|(id, asked, blocks)| {
        let output = say_all(blocks);
        let cut = output.get(..output.floor_char_boundary(TOLD_MAX));
        let who = if id.0.starts_with(LED) {
            "The session that started you ran this here"
        } else {
            "The user ran this themselves"
        };
        let said = format!("{who}: `{}`", asked.trim_start_matches(SHELL));
        tell(&id.0, json!(true), said, cut.map(str::to_owned))
    });
    words.collect()
}
