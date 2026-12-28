//! The request, held against what is made of it: its points that no item of the list quotes are
//! named once, when the turn would end.

use serde_json::{Value, json};

use super::{Loop, Mind};
use crate::native::facts;
use crate::native::gate::mode::Mode;
use crate::native::opinion::Work;
use crate::native::opinion::claims::changed_files;
use crate::session::block::say_all;
use crate::session::event::{Author, Body};
use crate::session::list::uncovered;
use crate::session::log::LogError;

/// The key of the fact that names the points that no item answers.
const NAMES: &str = "points";
/// A request of so many points is a longer one.
pub(super) const POINTS: usize = 3;
/// Points named at once, and how much of each.
const NAMED: usize = 12;
const LONG: usize = 200;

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

impl Loop {
    /// Whether this session has a person's request before it, which it may carry out.
    pub(super) fn has_request(&self) -> bool {
        !self.cx.past.is_off()
            && self.journal.opened().parent.is_none()
            && self.cx.gate.mode() != Mode::Plan
    }

    /// The points of the request that no item answers; nothing where it has few, where they were
    /// named already, or where nothing was changed: who only wanted to know something has it.
    async fn unlisted(&self) -> Vec<String> {
        let quotes: Vec<String> = self.journal.list(|list| {
            let items = list.items().iter();
            let quotes =
                items.flat_map(|item| [item.add.words.clone(), Some(item.add.text.clone())]);
            quotes.flatten().collect()
        });
        let look = move |work: &Work<'_>| {
            if was_told(work, NAMES, |_| true) || !changed_files(work) {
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

    /// Name the points that no item answers, once, when the turn would end; whether there were any.
    pub(super) async fn names_points(&self, mind: &mut Mind) -> Result<bool, LogError> {
        if !self.has_request() || !mind.once.insert(NAMES) {
            return Ok(false);
        }
        let left = self.unlisted().await;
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
        let text = format!(
            "No item of the list answers this of the request:\n{}{more}\nDo what is missing, or say in your answer why it asks for nothing. How the work is to be done needs no item.",
            named.join("\n")
        );
        self.journal
            .append(facts::tell(NAMES, json!(true), text, None))?;
        Ok(true)
    }
}
