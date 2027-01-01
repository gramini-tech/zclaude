//! What a person picks from a list that the screen puts up: a prompt to go back to, a model.

use std::time::Instant;

use serde_json::{Value, json};

use super::{Deck, Out, Purpose, own_ask, picker};
use crate::session::ask::FieldKind;
use crate::session::order::What;

impl Deck {
    pub(super) fn rewind(&mut self, now: Instant) {
        let why = match self.can.get("rewind").and_then(Value::as_str) {
            Some("talk_and_files" | "talk") if self.view.working() => {
                "Stop the turn first (Esc twice)."
            }
            Some("talk_and_files" | "talk") => "",
            Some("only_there") => "Going back is done in this session's own window.",
            Some(_) => "This session cannot go back.",
            None => "What this session can do is not known yet.",
        };
        if !why.is_empty() {
            self.say_notice(why, now);
            return;
        }
        let options: Vec<(String, String)> = self
            .view
            .prompts()
            .into_iter()
            .rev()
            .map(|(seq, text)| {
                let line = text.lines().next().unwrap_or_default().to_owned();
                (seq.to_string(), line)
            })
            .collect();
        if options.is_empty() {
            self.say_notice("There is no prompt to go back to.", now);
            return;
        }
        let panel = picker("Go back to before which prompt?", options, None);
        self.put_up(Purpose::Rewind, panel, now);
    }

    /// `/model T2`: the word says by itself which setting it is for. An agent whose settings are
    /// not known beforehand is asked for a model of that name. Without a word, all are shown.
    pub(super) fn set(&mut self, word: &str, now: Instant) -> Vec<Out> {
        if word.is_empty() {
            self.settings(now);
            return Vec::new();
        }
        let mut offered = self.options.iter().flat_map(|field| match &field.is {
            FieldKind::Choice { options, .. } => options
                .iter()
                .map(|o| (field.key.clone(), o.value.clone()))
                .collect(),
            _ => Vec::new(),
        });
        let found = offered.find(|(_, value)| value.eq_ignore_ascii_case(word));
        let (key, value) = match found {
            Some(found) => found,
            None if self.options.is_empty() => ("model".to_owned(), word.to_owned()),
            None => {
                self.say_notice(format!("There is no `{word}`; `/model` shows them."), now);
                return Vec::new();
            }
        };
        vec![self.own_order(&What::Set {
            values: [(key, json!(value))].into(),
        })]
    }

    fn settings(&mut self, now: Instant) {
        let fields = self.view.chosen().told_in(self.options.clone());
        if fields.is_empty() {
            self.say_notice("Nothing to choose here; `/model name` sets one.", now);
            return;
        }
        let panel = own_ask("Settings", fields);
        self.put_up(Purpose::Settings, panel, now);
    }
}
