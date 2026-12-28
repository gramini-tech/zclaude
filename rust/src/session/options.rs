//! What a session can be set to that means the same on every harness of ours: how strong a model,
//! how hard it thinks and how much it may do unasked. An agent of somebody else's has options of
//! its own beside these.

use std::collections::BTreeMap;

use serde_json::{Value, json};

use super::ask::{Choice, Field, FieldKind, check_form};
use super::event::{Body, Event};
use super::reading::Reading;
use crate::model::effort::Effort;
use crate::model::tiers::Tier;

pub const TIER: &str = "tier";
pub const EFFORT: &str = "effort";
pub const MODE: &str = "mode";
/// The minutes that the work asked for may take, from when it is set to the end of the turn.
pub const WITHIN: &str = "within";
/// The tier that writes what the session's own has decided.
pub const WRITER: &str = "writer";
/// How hard is thought while it is written. Models do not mean the same by a word for it.
pub const WRITER_EFFORT: &str = "writer_effort";
/// Before the name of a setting: the request to a program, and what the log says of its refusal.
pub const SET: &str = "set.";

const MODES: [(&str, &str); 5] = [
    ("plan", "Reads, and changes nothing but its plan"),
    ("ask", "Asks before it changes a file"),
    ("edits", "Changes files; asks before it goes further"),
    (
        "auto",
        "A model checks what goes further, and you are asked where none can",
    ),
    ("bypass", "Never asks"),
];

/// The form in which they are set. Nothing in it is required: what is left out stays as it is.
#[must_use]
pub fn fields() -> Vec<Field> {
    let one = |key: &str, label: &str, help: &str, options: Vec<Choice>| Field {
        key: key.to_owned(),
        label: label.to_owned(),
        is: FieldKind::Choice {
            options,
            many: false,
            free: false,
        },
        required: false,
        now: None,
        help: help.to_owned(),
    };
    let choice = |value: &str, help: String| Choice {
        value: value.to_owned(),
        label: value.to_owned(),
        help,
        preview: String::new(),
    };
    vec![
        one(
            TIER,
            "Model",
            "How strong. In the middle of a session the next request reads the conversation anew.",
            Tier::ALL
                .iter()
                .map(|tier| {
                    choice(
                        tier.as_str(),
                        tier.claude_family().unwrap_or_default().to_owned(),
                    )
                })
                .collect(),
        ),
        one(
            EFFORT,
            "Effort",
            "How hard it thinks. In the middle of a session the next request reads the conversation anew.",
            Effort::ALL
                .iter()
                .map(|effort| choice(effort.as_str(), String::new()))
                .collect(),
        ),
        one(
            MODE,
            "Mode",
            "How much it may do without asking.",
            MODES
                .iter()
                .map(|(word, help)| choice(word, (*help).to_owned()))
                .collect(),
        ),
    ]
}

/// How long the work may take, for a harness that can keep to it.
#[must_use]
pub fn within() -> Field {
    Field {
        key: WITHIN.to_owned(),
        label: "Time limit in minutes".to_owned(),
        is: FieldKind::Number {
            min: Some(1.0),
            max: None,
            step: Some(1.0),
        },
        required: false,
        now: None,
        help: "For what is asked next. It is told how much is left, and leaves what works before the end.".to_owned(),
    }
}

/// Who writes what the first one has decided, and how hard that one thinks, for a harness that can part the two.
#[must_use]
pub fn writer() -> [Field; 2] {
    let mut all = fields();
    let mut like = |at: usize, key: &str, label: &str, help: &str| Field {
        key: key.to_owned(),
        label: label.to_owned(),
        help: help.to_owned(),
        ..all.remove(at)
    };
    [
        like(
            0,
            WRITER,
            "Model that writes",
            "It writes what the session's model has decided, which then judges all of it. Left out, that is the same model.",
        ),
        like(
            0,
            WRITER_EFFORT,
            "Effort while it writes",
            "How hard the writing is thought about. Left out, medium for the same model. What is wanted, how it is built and whether it is right are thought about as hard as `effort` says.",
        ),
    ]
}

/// Whether `values` can be set where `offered` is all there is; the error says what is wrong. One
/// that offers nothing beforehand is asked when it runs.
pub fn check(offered: &[Field], values: &BTreeMap<String, Value>) -> Result<(), String> {
    if offered.is_empty() {
        return Ok(());
    }
    let values = values.clone().into_iter().collect();
    check_form(offered, &Value::Object(values))
}

/// Whether there is such a tier.
pub fn check_tier(tier: Option<&str>) -> Result<(), String> {
    let tier = tier.map(|tier| (TIER.to_owned(), Value::from(tier)));
    check(&fields(), &tier.into_iter().collect())
}

/// What the log says when a harness did not take a setting.
#[must_use]
pub fn refused(key: &str, word: &str, why: &str) -> Body {
    Body::Told {
        key: format!("{SET}{key}"),
        value: json!({ "refused": why, "value": word }),
        text: format!("{key} was not set: {why}"),
        quoted: None,
    }
}

/// How long the work may take, and since when.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limit {
    pub min: u64,
    pub from_ms: u64,
}

impl Limit {
    /// How much of it is over at `now_ms`, in percent, and the minutes that are left.
    #[must_use]
    pub const fn at(self, now_ms: u64) -> (u64, u64) {
        let all = self.min * 60_000;
        let gone = now_ms.saturating_sub(self.from_ms);
        let left = all.saturating_sub(gone).div_ceil(60_000);
        (gone * 100 / if all == 0 { 1 } else { all }, left)
    }
}

/// What a session is set to now, as far as anybody has set it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Chosen {
    pub tier: Option<String>,
    pub effort: Option<String>,
    pub mode: Option<String>,
    pub writer: Option<String>,
    pub writer_effort: Option<String>,
    pub within: Option<Limit>,
    /// What each was before it was set last: a harness that refuses goes on with that.
    before: BTreeMap<&'static str, Option<String>>,
}

impl Chosen {
    fn all(&mut self) -> [(&'static str, &mut Option<String>); 5] {
        [
            (TIER, &mut self.tier),
            (EFFORT, &mut self.effort),
            (MODE, &mut self.mode),
            (WRITER, &mut self.writer),
            (WRITER_EFFORT, &mut self.writer_effort),
        ]
    }
}

impl Chosen {
    /// `fields` with what they are set to.
    #[must_use]
    pub fn told_in(&self, mut fields: Vec<Field>) -> Vec<Field> {
        let set = [
            (TIER, &self.tier),
            (EFFORT, &self.effort),
            (MODE, &self.mode),
            (WRITER, &self.writer),
            (WRITER_EFFORT, &self.writer_effort),
        ];
        for field in &mut fields {
            if let Some((_, Some(word))) = set.iter().find(|(key, _)| field.key == **key) {
                field.now = Some(json!(word));
            }
        }
        fields
    }
}

impl Chosen {
    fn set(&mut self, values: &BTreeMap<String, Value>, at_ms: u64) {
        let mut before = std::mem::take(&mut self.before);
        for (key, now) in self.all() {
            if let Some(word) = values.get(key).and_then(Value::as_str) {
                before.insert(key, now.replace(word.to_owned()));
            }
        }
        self.before = before;
        if let Some(min) = values.get(WITHIN).and_then(Value::as_u64) {
            let from_ms = at_ms;
            self.within = (min > 0).then_some(Limit { min, from_ms });
        }
    }

    /// The harness did not take the option `key`: it goes on with what that was before.
    fn refuse(&mut self, key: &str, refused: Option<&str>) {
        let mut before = std::mem::take(&mut self.before);
        let all = self.all().into_iter();
        for (name, now) in all.filter(|(name, _)| *name == key) {
            // Something else may have been set before this no arrived.
            let was = before.remove(name).flatten();
            let was = was.filter(|was| Some(was.as_str()) != refused);
            if now.as_deref() == refused {
                *now = was;
            } else {
                before.insert(name, was);
            }
        }
        self.before = before;
    }
}

impl Reading for Chosen {
    type Out = Self;

    fn take(&mut self, event: &Event) {
        match &event.body {
            Body::Opened(opened) => self.tier.clone_from(&opened.tier),
            Body::Set { values } => self.set(values, event.at_ms),
            Body::Ended { .. } => self.within = None,
            Body::Told { key, value, .. } if value.get("refused").is_some() => {
                let key = key.strip_prefix(SET).unwrap_or_default();
                self.refuse(key, value.get("value").and_then(Value::as_str));
            }
            _ => {}
        }
    }

    fn out(&self) -> Self {
        self.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::gate::mode::Mode;

    #[test]
    fn only_what_is_offered_can_be_set() {
        let good =
            |values: Value| check(&fields(), &serde_json::from_value(values).unwrap()).is_ok();
        assert!(good(json!({})));
        assert!(good(json!({"tier": "T1", "effort": "max", "mode": "plan"})));
        for bad in [
            json!({"tier": "T9"}),
            json!({"effort": "ultra"}),
            json!({"mode": "careless"}),
            json!({"effort": 3}),
            json!({"colour": "red"}),
        ] {
            assert!(!good(bad.clone()), "{bad}");
        }
        assert!(check(&[], &[("colour".to_owned(), json!("red"))].into()).is_ok());
    }

    #[test]
    fn what_a_harness_refuses_leaves_what_was_set_before() {
        let read = |bodies: &[Body]| {
            let mut chosen = Chosen::default();
            for (seq, body) in (1..).zip(bodies) {
                chosen.take(&Event {
                    seq,
                    at_ms: 0,
                    ms: None,
                    body: body.clone(),
                });
            }
            chosen.mode
        };
        let set = |word: &str| Body::Set {
            values: [(MODE.to_owned(), json!(word))].into(),
        };
        let no = |word: &str| refused(MODE, word, "not here");
        let plan = Some("plan".to_owned());
        assert_eq!(read(&[set("bypass"), no("bypass")]), None);
        assert_eq!(read(&[set("plan"), set("bypass"), no("bypass")]), plan);
        // The no to the first arrives after the second was set.
        let late = [set("ask"), set("bypass"), set("plan"), no("bypass")];
        assert_eq!(read(&late), plan);
        assert_eq!(read(&[&late[..], &[no("plan")]].concat()), None);
    }

    #[test]
    fn every_mode_offered_is_one_the_gate_knows_by_that_word() {
        for (word, _) in MODES {
            assert_eq!(Mode::of(word).map(Mode::word), Some(word));
        }
    }
}
