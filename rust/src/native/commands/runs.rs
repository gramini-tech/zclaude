//! A command that the person runs themselves, with `!` before it. Nothing judges it and no fence holds
//! it, since it is theirs. They see its output at once; the model is told of it with what it reads
//! next, and answers it unless the settings say `respondToBashCommands: false`. What the session's lead
//! runs here goes through the gate like a command of the model's own, and wakes nobody.

use futures_util::future::BoxFuture;
use serde_json::{Value, json};

use super::table::{Row, find, split};
use super::{At, Line, Shown};
use crate::model::pool::blocking;
use crate::native::boot::settings::Settings;
use crate::native::tools::Cx;
use crate::native::tools::shell::{self, Shell};
use crate::session::block::Block;
use crate::session::event::{Author, Body, RunEnd};
use crate::session::ids::ItemId;
use crate::session::order::{Order, What};
use crate::session::wired::LED;

/// What the ids of their outputs begin with.
pub(super) const RAN: &str = "ran.";
/// Before a shell command, as it was asked for.
pub(super) const SHELL: &str = "! ";
/// What the model is asked for.
const ANSWER: &str = "The user ran a command themselves; its output is above. Say briefly what matters in it, or go on with the work that it was for.";

/// What an order has to do with a command of the person's: to run it, or to take in how it ended in a
/// terminal of theirs.
pub(super) fn wanted(at: &At, order: &Order) -> Option<(Line, BoxFuture<'static, ()>)> {
    let at = at.clone();
    match order.what.clone() {
        What::Run { command } => {
            let line = line_of(order, &command);
            let of = line.clone();
            Some((line, Box::pin(async move { run(&at, &of).await })))
        }
        What::Ran {
            command,
            exit,
            printed,
        } => {
            let line = line_of(order, &command);
            let of = line.clone();
            Some((
                line,
                Box::pin(async move { ended(&at, &of, exit, &printed).await }),
            ))
        }
        _ => None,
    }
}

/// What the person has run, as it is shown.
fn line_of(order: &Order, command: &str) -> Line {
    Line {
        id: ItemId(format!("{RAN}{}", order.id.0)),
        asked: format!("{SHELL}{command}"),
        name: String::new(),
        rest: command.to_owned(),
    }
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

async fn run(at: &At, line: &Line) {
    if line.rest.trim().is_empty() {
        return;
    }
    let input = json!({ "run": line.rest, "outside": "the user's own command" });
    let done = shell::run(&input, &at.cx).await;
    at.show(line, Ok(done.shown));
    is_answered(at).await.then(|| has_answered(&at.cx));
}

/// What the person ran in a terminal because the session asked for it has ended. The model waits for
/// that, whatever the settings say of commands of the person's own.
async fn ended(at: &At, line: &Line, exit: i32, printed: &str) {
    let printed = shell::as_read(printed);
    let keeps = move |cx: &Cx| shell::kept_output(&cx.piles, &printed, exit);
    let shown = at.cx.blocking(keeps).await;
    at.show(line, shown.map_err(|error| error.to_string()));
    has_answered(&at.cx);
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
