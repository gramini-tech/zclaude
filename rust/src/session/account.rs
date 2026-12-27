//! What a session says of its work at the end of a turn. Where it is sent back after that, its
//! account is kept and what it says next is added to it, so nothing has to be written twice.

use super::event::{Body, Event, Part};

/// The key of the fact that it was sent back after its account.
pub const KEY: &str = "account";
/// What it is told with it.
pub const KEPT: &str = "Your account of the work is kept and shown to the user. When this is dealt with, write only what is to be added to it or corrected in it, in a line or two, without repeating it or naming this note.";

/// The last thing said in words, in the newest turn that said any.
#[derive(Debug, Default)]
pub struct Account {
    kept: Vec<String>,
    last: String,
    /// The turn it belongs to has ended.
    is_over: bool,
}

impl Account {
    #[must_use]
    pub fn of<'a>(events: impl IntoIterator<Item = &'a Event>) -> Self {
        let mut account = Self::default();
        for event in events {
            account.take(event);
        }
        account
    }

    pub fn take(&mut self, event: &Event) {
        match &event.body {
            Body::Replied { parts, .. } => self.add(words(parts)),
            Body::Told { key, .. } if key == KEY && !self.last.is_empty() => {
                self.kept.push(std::mem::take(&mut self.last));
            }
            Body::Ended { .. } => self.is_over = true,
            _ => {}
        }
    }

    fn add(&mut self, text: String) {
        if text.is_empty() {
            return;
        }
        if self.is_over {
            self.kept.clear();
            self.is_over = false;
        }
        self.last = text;
    }

    /// All of it.
    #[must_use]
    pub fn text(&self) -> String {
        let all = self.kept.iter().chain([&self.last]);
        let all = all.map(String::as_str).filter(|text| !text.is_empty());
        all.collect::<Vec<_>>().join("\n\n")
    }
}

/// What a reply says in words.
fn words(parts: &[Part]) -> String {
    let texts = parts.iter().filter_map(|part| match part {
        Part::Text { text } => Some(text.trim()).filter(|text| !text.is_empty()),
        _ => None,
    });
    texts.collect::<Vec<_>>().join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::opinion::testkit::Log;

    #[test]
    fn what_is_said_after_a_note_stands_with_the_account_and_the_next_turn_begins_anew() {
        let mut log = Log::new();
        log.replied("Looking into it.");
        log.replied("Dates are parsed.");
        log.push(Body::Told {
            key: KEY.to_owned(),
            value: serde_json::Value::Null,
            text: KEPT.to_owned(),
            quoted: None,
        });
        log.replied("The lint was not run.");
        let text = |log: &Log| Account::of(&log.events).text();
        assert_eq!(text(&log), "Dates are parsed.\n\nThe lint was not run.");
        log.ended();
        assert!(
            text(&log).starts_with("Dates"),
            "until something else is said"
        );
        log.replied("Yes.");
        assert_eq!(text(&log), "Yes.");
    }
}
