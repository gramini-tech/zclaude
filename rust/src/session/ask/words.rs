//! An ask and its answers in plain words.

use serde_json::{Map, Value};

use super::{Ask, Field, FieldKind, Verdict, Want};
use crate::session::block::Block;

impl Ask {
    /// What led to it, and why the asker would choose what it recommends.
    #[must_use]
    pub fn story(&self) -> Vec<Block> {
        let advised = self.recommended.as_ref();
        let advised = advised.filter(|_| !self.because.is_empty());
        let advice = advised.map(|advised| {
            let choice = self.say(advised);
            Block::text(format!("Recommended: {choice}. {}", self.because))
        });
        let run = match &self.want {
            Want::Run(command) => command.shown(),
            _ => Vec::new(),
        };
        self.why.iter().cloned().chain(run).chain(advice).collect()
    }

    /// The answer that `words` give, where this asks for one thing. An option is known by its label.
    #[must_use]
    pub fn answer_in_words(&self, words: &str) -> Option<Value> {
        let words = words.trim();
        let fields = match &self.want {
            Want::Text => return Some(words.into()),
            Want::Form { fields } => fields.as_slice(),
            Want::Permit { .. } | Want::Run(_) | Want::Other(_) => return None,
        };
        let [field] = fields else { return None };
        let value: Value = match &field.is {
            FieldKind::Choice { options, many, .. } => {
                let picked = options.iter().find(|o| o.label.eq_ignore_ascii_case(words));
                let value = picked.map_or(words, |option| &option.value);
                if *many {
                    vec![value].into()
                } else {
                    value.into()
                }
            }
            FieldKind::Number { .. } | FieldKind::Switch => serde_json::from_str(words).ok()?,
            _ => words.into(),
        };
        Some(Map::from_iter([(field.key.clone(), value)]).into())
    }

    /// An answer in words: a choice by its label.
    #[must_use]
    pub fn say(&self, answer: &Value) -> String {
        let why = answer.get("deny").and_then(Value::as_str);
        why.map_or_else(|| self.say_given(answer), refused)
    }

    /// The same for an answer that is no refusal.
    fn say_given(&self, answer: &Value) -> String {
        let fields = match &self.want {
            Want::Form { fields } => fields,
            Want::Run(_) => return self.hands(answer).say(),
            Want::Permit { .. } => return self.verdict(answer).say(),
            _ => return plain(answer),
        };
        let words: Vec<String> = fields
            .iter()
            .filter_map(|field| Some((field, field.say(answer.get(&field.key)?)?)))
            .map(|(field, words)| match fields.len() {
                1 => words,
                _ => field.with(&words),
            })
            .collect();
        words.join("\n")
    }
}

impl Verdict {
    fn say(self) -> String {
        match self {
            Self::Allow(grant) => grant.label,
            Self::Deny(why) => refused(&why),
        }
    }
}

impl Field {
    /// What was given for it, in words; nothing if it was left open.
    fn say(&self, value: &Value) -> Option<String> {
        let label = |v: &Value| match &self.is {
            FieldKind::Choice { options, .. } => options
                .iter()
                .find(|o| Some(o.value.as_str()) == v.as_str())
                .map_or_else(|| plain(v), |o| o.label.clone()),
            _ => plain(v),
        };
        match value {
            Value::Array(many) => Some(many.iter().map(label).collect::<Vec<_>>().join(", ")),
            Value::Null => None,
            one => Some(label(one)),
        }
    }

    /// The question and its answer on one line; a question mark needs no colon after it.
    fn with(&self, words: &str) -> String {
        let colon = if self.label.ends_with('?') { "" } else { ":" };
        format!("{}{colon} {words}", self.label)
    }
}

pub(super) fn refused(why: &str) -> String {
    match why.trim() {
        "" => "no".to_owned(),
        why => format!("no: {why}"),
    }
}

/// A value as a person would write it: text without its quotes.
fn plain(value: &Value) -> String {
    value
        .as_str()
        .map_or_else(|| value.to_string(), str::to_owned)
}
