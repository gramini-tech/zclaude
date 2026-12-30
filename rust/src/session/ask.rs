//! Someone wants a value back: an approval, an answer, a form. One type serves them all, so one
//! form drawn per surface does too, and an answer is checked in one place.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::block::{Block, Ref, Unknown};
use super::ids::{AskId, ItemId, SessionId};

pub mod form;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Ask {
    pub id: AskId,
    /// The session that asks; a child's ask reaches the inbox of its root.
    pub from: SessionId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub about: Option<Ref>,
    pub title: String,
    /// What led to it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub why: Vec<Block>,
    pub want: Want,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recommended: Option<Value>,
    /// Whether the choice can be taken back. If so the team goes on with `recommended`.
    #[serde(default)]
    pub undoable: bool,
    #[serde(default)]
    pub stops: Stops,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until_ms: Option<u64>,
}

/// What stands still until the answer comes.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stops {
    Nothing,
    Item(ItemId),
    #[default]
    All,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Want {
    /// Leave to do something. Only an explicit grant allows.
    Permit {
        grants: Vec<Grant>,
    },
    Form {
        fields: Vec<Field>,
    },
    Text,
    #[serde(untagged)]
    Other(Unknown),
}

/// What exactly one button allows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Grant {
    pub label: String,
    /// What is allowed: a command's text, or a tool and what it touches.
    pub what: String,
    pub scope: Scope,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    Once,
    Session,
    /// In one project, until a time or until it is taken back.
    Project {
        root: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        until_ms: Option<u64>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Field {
    pub key: String,
    pub label: String,
    pub is: FieldKind,
    #[serde(default)]
    pub required: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub now: Option<Value>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub help: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FieldKind {
    Text {
        lines: u8,
    },
    Number {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        min: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        step: Option<f64>,
    },
    Switch,
    Choice {
        options: Vec<Choice>,
        #[serde(default)]
        many: bool,
        /// Whether an answer in one's own words is one too.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        free: bool,
    },
    /// `YYYY-MM-DD`.
    Date,
    Path,
    /// Goes to the keychain; the log only says that it was given.
    Secret,
    #[serde(untagged)]
    Other(Unknown),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Choice {
    pub value: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub help: String,
    /// What it would look like, to compare it with the others: shown as it is spaced.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub preview: String,
}

/// What an answer to [`Want::Permit`] says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    Allow(Grant),
    /// With the person's words, when there are any.
    Deny(String),
}

/// The answer that grants button `n`.
#[must_use]
pub fn allow(n: usize) -> Value {
    serde_json::json!({ "allow": n })
}

#[must_use]
pub fn deny(why: &str) -> Value {
    serde_json::json!({ "deny": why })
}

/// What an answer that was logged in place of a secret says.
#[must_use]
pub fn given() -> Value {
    serde_json::json!({ "given": true })
}

impl Ask {
    /// What an answer to a permission allows. Anything that is not exactly one of the grants
    /// offered is a refusal, whatever it says.
    #[must_use]
    pub fn verdict(&self, answer: &Value) -> Verdict {
        let Want::Permit { grants } = &self.want else {
            return Verdict::Deny("this ask is not for a permission".to_owned());
        };
        let granted = answer
            .get("allow")
            .and_then(Value::as_u64)
            .and_then(|n| usize::try_from(n).ok())
            .and_then(|n| grants.get(n));
        match granted {
            Some(grant) => Verdict::Allow(grant.clone()),
            None => Verdict::Deny(
                answer
                    .get("deny")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
            ),
        }
    }

    /// Whether `answer` is of the kind asked for; the error says what is wrong with it.
    pub fn check(&self, answer: &Value) -> Result<(), String> {
        match &self.want {
            Want::Permit { grants } => {
                let allows = answer.get("allow").and_then(Value::as_u64);
                if allows.is_some_and(|n| usize::try_from(n).is_ok_and(|n| n < grants.len()))
                    || answer.get("deny").is_some_and(Value::is_string)
                {
                    Ok(())
                } else {
                    Err("a permission is answered with one of its grants or a refusal".to_owned())
                }
            }
            Want::Text => answer
                .is_string()
                .then_some(())
                .ok_or_else(|| "the answer is text".to_owned()),
            Want::Form { fields } => check_form(fields, answer),
            Want::Other(_) => Err("this version cannot answer that kind of ask".to_owned()),
        }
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
        let Want::Form { fields } = &self.want else {
            return match answer.get("deny").and_then(Value::as_str) {
                Some("") => "no".to_owned(),
                Some(why) => format!("no: {why}"),
                None => plain(answer),
            };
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

    /// The answer as the log may hold it: a secret is only said to have been given.
    #[must_use]
    pub fn loggable(&self, answer: &Value) -> Value {
        let Want::Form { fields } = &self.want else {
            return answer.clone();
        };
        let mut out = answer.clone();
        if let Some(values) = out.as_object_mut() {
            for field in fields.iter().filter(|f| f.is == FieldKind::Secret) {
                if values.contains_key(&field.key) {
                    values.insert(field.key.clone(), given());
                }
            }
        }
        out
    }
}

/// Whether `answer` fits a form; the error says which field is wrong.
pub fn check_form(fields: &[Field], answer: &Value) -> Result<(), String> {
    let empty = Map::new();
    let values = match answer {
        Value::Object(values) => values,
        Value::Null => &empty,
        _ => return Err("a form is answered with its fields".to_owned()),
    };
    if let Some(stray) = values
        .keys()
        .find(|key| !fields.iter().any(|f| f.key == **key))
    {
        return Err(format!("the form has no field {stray:?}"));
    }
    for field in fields {
        match values.get(&field.key) {
            None | Some(Value::Null) if field.required => {
                return Err(format!("{} is required", field.label));
            }
            None | Some(Value::Null) => {}
            Some(value) => check_field(&field.is, value)
                .map_err(|wrong| format!("{}: {wrong}", field.label))?,
        }
    }
    Ok(())
}

fn check_field(kind: &FieldKind, value: &Value) -> Result<(), String> {
    let text = || value.as_str().ok_or("this is text");
    match kind {
        FieldKind::Text { .. } | FieldKind::Path | FieldKind::Secret => text().map(|_| ())?,
        FieldKind::Number { min, max, .. } => {
            let n = value.as_f64().ok_or("this is a number")?;
            if min.is_some_and(|min| n < min) || max.is_some_and(|max| n > max) {
                return Err(match (min, max) {
                    (Some(min), Some(max)) => format!("between {min} and {max}"),
                    (Some(min), None) => format!("at least {min}"),
                    _ => format!("at most {}", max.unwrap_or_default()),
                });
            }
        }
        FieldKind::Switch => {
            value.as_bool().ok_or("this is on or off")?;
        }
        FieldKind::Choice {
            options,
            many,
            free,
        } => {
            let one = |v: &Value| {
                let given = v.as_str().ok_or("choose one of the options")?;
                (options.iter().any(|o| o.value == given) || (*free && !given.trim().is_empty()))
                    .then_some(())
                    .ok_or("choose one of the options")
            };
            if *many {
                value
                    .as_array()
                    .ok_or("choose any of the options")?
                    .iter()
                    .try_for_each(one)?;
            } else {
                one(value)?;
            }
        }
        FieldKind::Date => {
            chrono::NaiveDate::parse_from_str(text()?, "%Y-%m-%d")
                .map_err(|_| "a date is written 2026-12-31")?;
        }
        FieldKind::Other(_) => return Err("this version cannot fill in this field".to_owned()),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ask(want: Want) -> Ask {
        Ask {
            id: "a1".into(),
            from: "s1".into(),
            about: None,
            title: "t".into(),
            why: vec![],
            want,
            recommended: None,
            undoable: false,
            stops: Stops::All,
            until_ms: None,
        }
    }

    fn permit() -> Ask {
        ask(Want::Permit {
            grants: vec![Grant {
                label: "Allow once".into(),
                what: "git push".into(),
                scope: Scope::Once,
            }],
        })
    }

    #[test]
    fn nothing_but_an_offered_grant_allows() {
        let ask = permit();
        assert!(matches!(ask.verdict(&allow(0)), Verdict::Allow(g) if g.what == "git push"));
        for answer in [
            allow(1),
            json!({"allow": true}),
            json!({"allow": "0"}),
            json!("yes"),
            json!(true),
            json!({"permit": 0}),
            Value::Null,
        ] {
            assert!(matches!(ask.verdict(&answer), Verdict::Deny(_)), "{answer}");
            assert!(ask.check(&answer).is_err(), "{answer}");
        }
        assert_eq!(
            ask.verdict(&deny("not now")),
            Verdict::Deny("not now".into())
        );
    }

    #[test]
    fn words_answer_what_asks_for_one_thing_and_never_a_permission() {
        let one = |is| Field {
            key: "k".into(),
            label: "K".into(),
            is,
            required: true,
            now: None,
            help: String::new(),
        };
        let choice = |many| FieldKind::Choice {
            options: vec![Choice {
                value: "a".into(),
                label: "The first".into(),
                help: String::new(),
                preview: String::new(),
            }],
            many,
            free: true,
        };
        let form = |fields| ask(Want::Form { fields });
        for (is, words, answer) in [
            (choice(false), " the first ", json!({"k": "a"})),
            (choice(false), "neither", json!({"k": "neither"})),
            (choice(true), "The first", json!({"k": ["a"]})),
            (FieldKind::Switch, "true", json!({"k": true})),
            (FieldKind::Text { lines: 1 }, "so", json!({"k": "so"})),
        ] {
            let asked = form(vec![one(is)]);
            assert_eq!(asked.answer_in_words(words), Some(answer.clone()));
            assert_eq!(asked.check(&answer), Ok(()), "{answer}");
        }
        assert_eq!(ask(Want::Text).answer_in_words("so"), Some(json!("so")));
        let switch = form(vec![one(FieldKind::Switch)]);
        assert_eq!(switch.answer_in_words("perhaps"), None);
        let two = form(vec![one(choice(false)), one(choice(false))]);
        assert_eq!(two.answer_in_words("a"), None, "which of the two?");
        assert_eq!(permit().answer_in_words("Allow once"), None);
    }

    #[test]
    fn a_form_says_which_field_is_wrong() {
        let field = |key: &str, is, required| Field {
            key: key.into(),
            label: key.to_uppercase(),
            is,
            required,
            now: None,
            help: String::new(),
        };
        let choice = |many| FieldKind::Choice {
            options: vec![Choice {
                value: "a".into(),
                label: "A".into(),
                help: String::new(),
                preview: String::new(),
            }],
            many,
            free: false,
        };
        let ask = ask(Want::Form {
            fields: vec![
                field("name", FieldKind::Text { lines: 1 }, true),
                field(
                    "n",
                    FieldKind::Number {
                        min: Some(1.0),
                        max: Some(9.0),
                        step: None,
                    },
                    false,
                ),
                field("pick", choice(false), false),
                field("any", choice(true), false),
                field("day", FieldKind::Date, false),
                field("key", FieldKind::Secret, false),
            ],
        });
        let good = json!({"name":"x","n":3,"pick":"a","any":["a"],"day":"2026-12-31","key":"s"});
        assert_eq!(ask.check(&good), Ok(()));
        for (answer, says) in [
            (json!({}), "NAME is required"),
            (json!({"name":"x","n":10}), "N: between 1 and 9"),
            (
                json!({"name":"x","pick":"b"}),
                "PICK: choose one of the options",
            ),
            (
                json!({"name":"x","any":["b"]}),
                "ANY: choose one of the options",
            ),
            (
                json!({"name":"x","day":"31.12."}),
                "DAY: a date is written 2026-12-31",
            ),
            (
                json!({"name":"x","other":1}),
                "the form has no field \"other\"",
            ),
        ] {
            assert_eq!(ask.check(&answer), Err(says.to_owned()));
        }
        assert_eq!(ask.loggable(&good)["key"], given());
        assert_eq!(ask.loggable(&good)["name"], "x");
    }

    #[test]
    fn an_ask_comes_back_as_it_went_and_a_new_kind_cannot_be_answered() {
        let ask = permit();
        let text = serde_json::to_string(&ask).unwrap();
        assert_eq!(serde_json::from_str::<Ask>(&text).unwrap(), ask);
        let want: Want = serde_json::from_value(json!({"kind":"signature","say":"sign"})).unwrap();
        let newer = super::Ask { want, ..permit() };
        assert!(newer.check(&json!("x")).is_err());
        assert!(matches!(newer.verdict(&allow(0)), Verdict::Deny(_)));
    }
}
