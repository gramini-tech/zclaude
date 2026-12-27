//! The request, held against what is made of it. Its points that no item of the list quotes are
//! named; and before the first change of a longer request the model says where it means to do
//! otherwise than the words, as most work that failed had weighed the right reading and left it.

use std::collections::BTreeMap;

use serde_json::{Value, json};

use super::{Loop, Mind};
use crate::native::cancel::Cancel;
use crate::native::facts;
use crate::native::gate::mode::Mode;
use crate::native::opinion::Work;
use crate::session::block::Block;
use crate::session::block::say_all;
use crate::session::event::{Author, Body, Call, RunEnd};
use crate::session::list::{points, uncovered};
use crate::session::log::LogError;

/// The key of the fact that says how far the question before the first change is.
const ADVISER: &str = "adviser";
/// That of the points that no item answers; its value: whether they were named at the end.
const NAMES: &str = "points";
/// A request of so many points is worth a reply of its own before anything is changed.
pub(super) const POINTS: usize = 3;
/// Points named at once, and how much of each.
const NAMED: usize = 12;
const LONG: usize = 200;

const QUESTION: &str = "Nothing is changed yet. The user can still change this request, and you are their adviser: name each requirement in it that you mean to meet otherwise than its words say, or that can be read in more than one way, each with your reason in a sentence. If there is none, say so. Make no change in this reply.";
const STANDS: &str = "The request stands as it is written. Go through what you have named: keep to the words, and `ask` where only the user can decide. Then go on.";

/// What the person has asked for since the last turn ended, and after which event.
pub(super) fn request(work: &Work<'_>) -> (u64, String) {
    let since = work.turn_since();
    let said = work.events.iter().filter(|event| event.seq > since);
    let said = said.filter_map(|event| match &event.body {
        Body::Said {
            by: Author::Owner { .. },
            content,
            ..
        } => Some(say_all(content)),
        _ => None,
    });
    (since, said.collect::<Vec<_>>().join("\n\n"))
}

/// A point as it is named: without its line breaks, and not all of a long one.
fn in_a_line(point: &str) -> String {
    let words: Vec<&str> = point.split_whitespace().collect();
    words.join(" ").chars().take(LONG).collect()
}

/// Whether the model was told `key` about that request, with a value that `is_it`. The log knows it
/// also after the window was folded up or the worker started again.
pub(super) fn was_told(work: &Work<'_>, key: &str, is_it: impl Fn(&Value) -> bool) -> bool {
    let since = work.turn_since();
    let mut later = work.events.iter().filter(|event| event.seq > since);
    later.any(|event| {
        matches!(&event.body, Body::Told { key: of, value, .. } if of == key && is_it(value))
    })
}

/// After which event the person asked for what the model has still to answer that question on.
pub(super) fn open_since(told: &BTreeMap<String, Value>) -> Option<&Value> {
    let asked = told.get(ADVISER)?;
    let is_open = asked.get("open") == Some(&Value::Bool(true));
    asked.get("since").filter(|_| is_open)
}

impl Loop {
    /// Whether this session has a person's request before it, which it may carry out.
    pub(super) fn has_request(&self) -> bool {
        !self.cx.past.is_off()
            && self.journal.opened().parent.is_none()
            && self.cx.gate.mode() != Mode::Plan
    }

    /// The points of the request that no item answers; nothing where it has few, or where they were
    /// named already: once at the end, they are not named beside a later change.
    async fn unlisted(&self, is_end: bool) -> Vec<String> {
        let quotes: Vec<String> = self.journal.list(|list| {
            let items = list.items().iter();
            let quotes =
                items.flat_map(|item| [item.add.words.clone(), Some(item.add.text.clone())]);
            quotes.flatten().collect()
        });
        let look = move |work: &Work<'_>| {
            if was_told(work, NAMES, |at_end| !is_end || *at_end == json!(true)) {
                return vec![];
            }
            let (_, request) = request(work);
            let quotes: Vec<&str> = quotes.iter().map(String::as_str).collect();
            let left = uncovered(&request, &quotes).into_iter();
            left.map(in_a_line).collect()
        };
        let left = self.cx.blocking(move |cx| cx.past.judge(cx, look)).await;
        left.unwrap_or_default()
    }

    /// Name the points that no item answers, once beside the first change and once when the turn
    /// would end; whether there were any.
    pub(super) async fn names_points(
        &self,
        mind: &mut Mind,
        is_end: bool,
    ) -> Result<bool, LogError> {
        let once = if is_end { "points.end" } else { "points" };
        if !self.has_request() || !mind.once.insert(once) {
            return Ok(false);
        }
        // Weighed at the end, they are not named again beside a later change.
        if is_end {
            mind.once.insert("points");
        }
        let left = self.unlisted(is_end).await;
        if left.is_empty() {
            return Ok(false);
        }
        let named: Vec<String> = left
            .iter()
            .take(NAMED)
            .map(|one| format!("- {one}"))
            .collect();
        let more = left.len().saturating_sub(NAMED);
        let more = if more == 0 {
            String::new()
        } else {
            format!("\nand {more} more")
        };
        let what = if is_end {
            "Do what is missing, or say in your answer why it asks for nothing. How the work is to be done needs no item."
        } else {
            "`add` each that asks for a result, with its `words`; how the work is to be done needs no item."
        };
        let text = format!(
            "No item of the list answers this of the request:\n{}{more}\n{what}",
            named.join("\n")
        );
        self.journal
            .append(facts::tell(NAMES, json!(is_end), text, None))?;
        Ok(true)
    }

    /// After which event the person asked for what is before it, where that is long enough for a
    /// question and none was asked yet.
    async fn is_unasked(&self) -> Option<u64> {
        let look = |work: &Work<'_>| {
            let (since, text) = request(work);
            let is_long = points(&text).len() >= POINTS;
            (is_long && !was_told(work, ADVISER, |_| true)).then_some(since)
        };
        let seen = self.cx.blocking(move |cx| cx.past.judge(cx, look)).await;
        seen.flatten()
    }

    /// Before the first change of a longer request: the calls that would change something wait for
    /// one answer. The calls that are to run now.
    pub(super) async fn asks_first(&self, called: Vec<Call>) -> Result<Vec<Call>, LogError> {
        let is_change = self.has_request() && called.iter().any(|call| self.changes(call));
        let since = if is_change {
            self.is_unasked().await
        } else {
            None
        };
        let Some(since) = since else {
            return Ok(called);
        };
        let (held, runs): (Vec<Call>, Vec<Call>) =
            called.into_iter().partition(|call| self.changes(call));
        for call in held {
            let why = "Not done yet: a question comes before the first change. Make this call again after it.";
            self.journal.append(Body::Ran {
                call: call.id,
                how: RunEnd::Denied(why.to_owned()),
                shown: vec![Block::text(why)],
                full: None,
                touched: vec![],
            })?;
        }
        let asked = json!({ "since": since, "open": true });
        self.journal
            .append(facts::tell(ADVISER, asked, QUESTION.to_owned(), None))?;
        Ok(runs)
    }

    /// A reply has come after that question: the request stands. Whether it was the answer.
    pub(super) fn is_answer_first(&self, cancel: &Cancel) -> Result<bool, LogError> {
        let Some(since) = open_since(self.window.told()) else {
            return Ok(false);
        };
        if cancel.is_cancelled() {
            return Ok(false);
        }
        let stands = json!({ "since": since, "open": false });
        self.journal
            .append(facts::tell(ADVISER, stands, STANDS.to_owned(), None))?;
        Ok(true)
    }
}
