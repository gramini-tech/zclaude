//! What the session's stream says, taken into the deck: its lines, and what of this screen it settles.

use std::time::Instant;

use serde_json::Value;

use super::{Deck, Purpose, picker};
use crate::agui::event::{Event, Message};
use crate::agui::screen::{is_owner, seq_of};
use crate::session::ids::AskId;

impl Deck {
    /// The line to the daemon is there, or was cut.
    pub(super) fn is_connected(&mut self, is_there: bool) {
        self.connected = is_there;
        if is_there {
            self.view.is_opened_again();
        }
    }

    /// Take in what the session's stream says.
    pub(super) fn told(&mut self, event: Event, now: Instant) {
        let drawn = self.view.take(event, self.look);
        self.printed.extend(drawn.lines);
        for id in drawn.messages {
            if let Some(message) = self.view.message(&id).cloned() {
                self.settle(&message, now);
            }
        }
    }

    /// What was sent from here, or was open here, is settled by this message of the log.
    fn settle(&mut self, message: &Message, now: Instant) {
        let text = |field: &str| message.field(field).and_then(Value::as_str);
        match message.activity() {
            None if is_owner(message) => {
                self.composer.remember(&message.words());
                self.sending.retain(|s| s.order != message.id);
            }
            Some("shown") => {
                self.composer.remember(text("asked").unwrap_or_default());
                let id = text("id").unwrap_or_default().to_owned();
                self.sending.retain(|s| !id.ends_with(&s.order));
            }
            Some("asked") if message.field("answer").is_some() => {
                self.answered
                    .remove(&AskId::from(text("id").unwrap_or_default()));
            }
            Some("rewound") if std::mem::take(&mut self.rewinding) => {
                let options = vec![
                    ("no".to_owned(), "Keep it so".to_owned()),
                    ("yes".to_owned(), "Put back".to_owned()),
                ];
                let panel = picker("Gone back. Undo that?", options, Some("no"));
                let seq = seq_of(message).unwrap_or_default();
                self.put_up(Purpose::PutBack(seq), panel, now);
            }
            _ => {}
        }
    }
}
