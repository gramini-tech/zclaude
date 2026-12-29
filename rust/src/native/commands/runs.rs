//! A command that the person runs themselves, with `!` before it. Nothing judges it and no fence holds
//! it, since it is theirs. They see its output at once; the model is told of it with what it reads
//! next, and answers it unless the settings say `respondToBashCommands: false`.

use std::collections::BTreeSet;

use serde_json::{Value, json};

use super::{At, Line};
use crate::model::pool::blocking;
use crate::native::boot::settings::Settings;
use crate::native::facts::tell;
use crate::native::tools::{Cx, shell};
use crate::session::block::{Block, say_all};
use crate::session::event::{Author, Body, Event};
use crate::session::ids::ItemId;
use crate::session::order::Order;
use crate::session::reading::live;

/// What the ids of their outputs begin with.
const RAN: &str = "ran.";
/// This much of an output is told; `look` has the rest.
const TOLD_MAX: usize = 16 * 1024;
/// What the model is asked for.
const ANSWER: &str = "The user ran a command themselves; its output is above. Say briefly what matters in it, or go on with the work that it was for.";

pub(super) fn shown_as(order: &Order) -> ItemId {
    ItemId(format!("{RAN}{}", order.id.0))
}

/// Whether an answer is the output of a command that the person ran.
#[must_use]
pub fn is_persons_run(id: &ItemId) -> bool {
    id.0.starts_with(RAN)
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

/// What the person has run and the model has not heard of.
pub async fn untold(cx: &Cx) -> Vec<Body> {
    let events = cx.journal.history().await;
    events.map_or_else(|_| Vec::new(), |events| untold_in(&live(&events)))
}

fn untold_in(events: &[&Event]) -> Vec<Body> {
    let told = events.iter().filter_map(|event| match &event.body {
        Body::Told { key, .. } if key.starts_with(RAN) => Some(key.as_str()),
        _ => None,
    });
    let told: BTreeSet<&str> = told.collect();
    let ran = events.iter().filter_map(|event| match &event.body {
        Body::Shown { id, asked, blocks } if is_persons_run(id) => Some((id, asked, blocks)),
        _ => None,
    });
    let new = ran.filter(|(id, ..)| !told.contains(id.0.as_str()));
    let words = new.map(|(id, asked, blocks)| {
        let output = say_all(blocks);
        let cut = output.get(..output.floor_char_boundary(TOLD_MAX));
        let said = format!(
            "The user ran this themselves: `{}`",
            asked.trim_start_matches("! ")
        );
        tell(&id.0, json!(true), said, cut.map(str::to_owned))
    });
    words.collect()
}
