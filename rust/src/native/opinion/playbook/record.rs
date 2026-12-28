//! The record of what the person said while something was made: it is quoted in the document, so that
//! the project keeps what they asked for, refused and decided.

use super::STAGE;
use crate::native::opinion::Work;
use crate::session::block::say_all;
use crate::session::event::{Author, Body, Event};
use crate::session::list::words;

/// So many words in a row are a quote; a message with fewer decides nothing by itself.
const RUN: usize = 4;
/// Messages named at once, and how much of each.
const NAMED: usize = 5;
const LONG: usize = 160;

/// Whether an event is the beginning of a skill that goes by phases.
fn begins(event: &Event) -> bool {
    matches!(&event.body, Body::Told { key, value, .. }
        if key.starts_with(STAGE) && value.as_array().is_some_and(Vec::is_empty))
}

/// What the person has said since the turn in which the skill began.
fn said(work: &Work<'_>) -> Vec<String> {
    let begun = work.events.iter().rposition(|event| begins(event));
    let before = work.events.get(..begun.unwrap_or_default());
    let ended = before
        .unwrap_or_default()
        .iter()
        .rposition(|event| matches!(event.body, Body::Ended { .. }));
    let since = work.events.iter().skip(ended.map_or(0, |at| at + 1));
    let by_the_person = since.filter_map(|event| match &event.body {
        Body::Said {
            by: Author::Owner { .. },
            content,
            ..
        } => Some(say_all(content)),
        _ => None,
    });
    by_the_person.collect()
}

fn is_quoted(message: &str, record: &[String]) -> bool {
    let message = words(message);
    message.len() < RUN
        || message
            .windows(RUN)
            .any(|run| record.windows(RUN).any(|there| there == run))
}

/// What stands against the record: the messages that it does not quote.
pub(super) fn unquoted(work: &Work<'_>, name: &str, part: &str) -> Vec<String> {
    let record = words(part);
    let left: Vec<String> = said(work)
        .into_iter()
        .filter(|m| !is_quoted(m, &record))
        .collect();
    if left.is_empty() {
        return vec![];
    }
    let shown = left.iter().take(NAMED).map(|message| {
        let line: Vec<&str> = message.split_whitespace().collect();
        let line: String = line.join(" ").chars().take(LONG).collect();
        format!("\"{line}\"")
    });
    let shown: Vec<String> = shown.collect();
    vec![format!(
        "{name:?} does not quote what the user said, {} of their messages: {}. Give each a row: the date, their words where they ask, refuse or decide, and what it changed",
        left.len(),
        shown.join("; ")
    )]
}
