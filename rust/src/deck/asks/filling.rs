//! The fields of a form, one after the other: what is taken for a value, and what is wrong with it.

use serde_json::{Map, Value, json};

use super::{Panel, Pressed};
use crate::session::ask::{FieldKind, Want};

impl Panel {
    /// What was typed, as the value the field asks for.
    pub(super) fn fills(&mut self, text: &str) -> Pressed {
        let Some(field) = self.current().cloned() else {
            return if text.trim().is_empty() {
                Pressed::Nothing
            } else {
                Pressed::Answer(json!(text))
            };
        };
        if text.trim().is_empty() {
            return self.accept(field.now);
        }
        match &field.is {
            FieldKind::Number { .. } => match text.trim().parse::<f64>() {
                Ok(n) if n.is_finite() => self.accept(Some(json!(n))),
                _ => {
                    self.wrong = Some(format!("{}: this is a number", field.label));
                    Pressed::Redraw
                }
            },
            FieldKind::Choice {
                options,
                many: true,
                ..
            } => {
                let mut all: Vec<String> = self
                    .ticked
                    .iter()
                    .filter_map(|n| options.get(*n).map(|o| o.value.clone()))
                    .collect();
                all.push(text.to_owned());
                self.accept(Some(json!(all)))
            }
            FieldKind::Date | FieldKind::Path => self.accept(Some(json!(text.trim()))),
            _ => self.accept(Some(json!(text))),
        }
    }

    /// Take the field's value and go to the next, or answer when it was the last.
    pub(super) fn accept(&mut self, value: Option<Value>) -> Pressed {
        let Some(field) = self.current().cloned() else {
            return Pressed::Nothing;
        };
        let mut one = self.ask.clone();
        one.want = Want::Form {
            fields: vec![field.clone()],
        };
        let given: Map<String, Value> = value
            .iter()
            .map(|v| (field.key.clone(), v.clone()))
            .collect();
        if let Err(wrong) = one.check(&Value::Object(given)) {
            self.wrong = Some(wrong);
            return Pressed::Redraw;
        }
        self.wrong = None;
        if let Some(value) = value {
            self.values.insert(field.key, value);
        }
        self.field += 1;
        if self.current().is_some() {
            self.open();
            return Pressed::Redraw;
        }
        self.field -= 1;
        Pressed::Answer(Value::Object(self.values.clone()))
    }
}
