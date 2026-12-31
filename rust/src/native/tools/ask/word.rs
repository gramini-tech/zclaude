//! What the tool takes beside questions: a word to the person, and that a question has settled itself.

use serde_json::Value;

use crate::native::speaker::word::Given;
use crate::native::tools::{Cx, Done};
use crate::session::ask::Want;
use crate::session::block::Block;
use crate::session::reading::Open;

/// Something is said, and nothing is asked.
pub(super) fn is_word(input: &Value) -> bool {
    input.get("give").is_some() || (input.get("tell").is_some() && input.get("question").is_none())
}

pub(super) fn word(input: &Value) -> Given {
    let files = input.get("give").cloned().unwrap_or_default();
    let files = serde_json::from_value(files).unwrap_or_default();
    let answers = input.get("answers") == Some(&Value::Bool(true));
    Given::plain(text(input, "tell").to_owned(), files, answers)
}

fn text<'a>(input: &'a Value, key: &str) -> &'a str {
    input.get(key).and_then(Value::as_str).unwrap_or_default()
}

/// What came of saying it.
pub(super) fn said(told: Result<String, String>) -> Done {
    told.map_or_else(Done::failed, |told| Done::ok(vec![Block::text(told)]))
}

/// An open question that nobody has to answer any more.
pub(super) fn withdrawn(question: &str, input: &Value, cx: &Cx) -> Done {
    let wanted = question.trim().to_lowercase();
    let open = cx.journal.now().asks;
    let is_it = |open: &&Open| {
        let is_question = matches!(open.ask.want, Want::Form { .. });
        is_question && !wanted.is_empty() && open.ask.title.to_lowercase().contains(&wanted)
    };
    let Some(it) = open.iter().find(is_it) else {
        return Done::failed("No open question says that.");
    };
    let why = match text(input, "because").trim() {
        "" => "It has settled itself.",
        why => why,
    };
    match cx.journal.withdraw(&it.ask.id, why) {
        Ok(()) => Done::ok(vec![Block::text("Taken back.")]),
        Err(error) => Done::failed(error.to_string()),
    }
}
