//! What the model has not heard yet of the commands that the person or the session's lead ran here.

use std::collections::BTreeSet;

use serde_json::json;

use super::runs::{RAN, SHELL};
use crate::native::facts::tell;
use crate::native::tools::Cx;
use crate::session::block::say_all;
use crate::session::event::{Body, Event};
use crate::session::ids::ItemId;
use crate::session::reading::live;
use crate::session::wired::LED;

/// This much of an output is told; `look` has the rest.
const TOLD_MAX: usize = 16 * 1024;

/// Whether an answer is the output of a shell command that the person or the session's lead ran, of
/// which the model is told.
#[must_use]
pub fn is_told(id: &ItemId, asked: &str) -> bool {
    asked.starts_with(SHELL) && [RAN, LED].iter().any(|by| id.0.starts_with(by))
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
