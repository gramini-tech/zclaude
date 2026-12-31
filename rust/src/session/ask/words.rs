//! An ask and its answers in plain words.

use serde_json::{Map, Value};

use super::{Ask, Field, FieldKind, Want};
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
        self.why.iter().cloned().chain(advice).collect()
    }

    /// The answer that `words` give, where this asks for one thing. An option is known by its label.
    #[must_use]
    pub fn answer_in_words(&self, words: &str) -> Option<Value> {
        let words = words.trim();
        let fields = match &self.want {
            Want::Text => return Some(words.into()),
            Want::Form { fields } => fields.as_slice(),
            Want::Permit { .. } | Want::Other(_) => return None,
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
        let plain = |v: &Value| v.as_str().map_or_else(|| v.to_string(), str::to_owned);
        let fields = match (&self.want, answer.get("deny").and_then(Value::as_str)) {
            (Want::Form { fields }, None) => fields,
            (_, Some("")) => return "no".to_owned(),
            (_, Some(why)) => return format!("no: {why}"),
            (_, None) => return plain(answer),
        };
        let one = |field: &Field| {
            let value = answer.get(&field.key)?;
            let label = |v: &Value| match &field.is {
                FieldKind::Choice { options, .. } => options
                    .iter()
                    .find(|o| Some(o.value.as_str()) == v.as_str())
                    .map_or_else(|| plain(v), |o| o.label.clone()),
                _ => plain(v),
            };
            let words = match value {
                Value::Array(many) => many.iter().map(label).collect::<Vec<_>>().join(", "),
                Value::Null => return None,
                one => label(one),
            };
            Some(if fields.len() == 1 {
                words
            } else {
                format!("{}: {words}", field.label)
            })
        };
        let words: Vec<String> = fields.iter().filter_map(one).collect();
        words.join("\n")
    }
}
