//! What the model says of its list.

use serde::Deserialize;
use serde_json::{Value, json};

use crate::model::kinds::Kind;
use crate::native::tools::input::one_or_many;

#[derive(Debug, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Input {
    #[serde(default, deserialize_with = "one_or_many")]
    pub add: Vec<Add>,
    #[serde(default, deserialize_with = "one_or_many")]
    pub set: Vec<Set>,
    pub start: Option<String>,
    #[serde(default, deserialize_with = "one_or_many")]
    pub done: Vec<Claim>,
    #[serde(default, deserialize_with = "one_or_many")]
    pub verify: Vec<Verdict>,
    /// Minutes that the whole request may take.
    pub limit: Option<u32>,
    pub note: Option<Note>,
}

#[derive(Debug, PartialEq, Deserialize)]
#[serde(untagged)]
pub enum Add {
    Text(String),
    Whole(Box<New>),
}

#[derive(Debug, Default, PartialEq, Deserialize)]
pub struct New {
    pub text: String,
    pub kind: Option<String>,
    pub words: Option<String>,
    pub rank: Option<u64>,
    pub check: Option<String>,
    pub within: Option<u32>,
    pub effort: Option<String>,
    #[serde(default, deserialize_with = "one_or_many")]
    pub needs: Vec<String>,
    pub found: Option<String>,
    /// Of an item for a child: what it may change for it beside its own.
    #[serde(default, deserialize_with = "one_or_many")]
    pub paths: Vec<String>,
    /// The child whose it is to be, or `lead`.
    pub to: Option<String>,
    /// What shows it, where it is done already.
    pub evidence: Option<String>,
}

impl Add {
    /// That it is done, where it says so.
    fn claim(&self) -> Option<Claim> {
        let Self::Whole(new) = self else {
            return None;
        };
        Some(Claim::Shown {
            item: new.text.clone(),
            evidence: Some(new.evidence.clone()?),
        })
    }
}

impl From<Add> for New {
    fn from(add: Add) -> Self {
        match add {
            Add::Whole(new) => *new,
            Add::Text(text) => Self {
                text,
                ..Default::default()
            },
        }
    }
}

/// One change of the list, in the order in which they are made.
pub enum Step {
    Set(Box<Set>),
    Start(String),
    Verify(Verdict),
    Done(Claim),
    Limit(u32),
    Note(Note),
}

impl Input {
    /// What it says beside the items to add.
    pub fn steps(self) -> (Vec<Add>, Vec<Step>) {
        let shown = self.add.iter().filter_map(Add::claim);
        let shown: Vec<Claim> = shown.collect();
        let steps = (self.set.into_iter().map(Box::new).map(Step::Set))
            .chain(self.start.map(Step::Start))
            .chain(self.verify.into_iter().map(Step::Verify))
            .chain(shown.into_iter().chain(self.done).map(Step::Done))
            .chain(self.limit.map(Step::Limit))
            .chain(self.note.map(Step::Note));
        (self.add, steps.collect())
    }
}

#[derive(Debug, PartialEq, Deserialize)]
pub struct Set {
    pub item: String,
    pub kind: Option<String>,
    pub rank: Option<u64>,
    pub check: Option<String>,
    pub within: Option<u32>,
    pub effort: Option<String>,
    /// What shows that there is more in it than anybody knew, and what is left.
    pub more: Option<String>,
    pub needs: Option<Vec<String>>,
    /// What is in the way; empty when it is gone.
    pub hold: Option<String>,
    /// How far it is: what is done and what is next.
    pub status: Option<String>,
    /// Why whoever has it cannot do it.
    pub fail: Option<String>,
    /// Why nobody needs it.
    pub cancel: Option<String>,
    pub to: Option<String>,
}

/// What takes an item out of the hands of whoever has it.
pub enum End {
    Fail(String),
    Cancel(String),
    Give(String),
}

impl Set {
    /// It is taken out of the change: all else is said before it.
    pub fn end(&mut self) -> Option<End> {
        let cancel = self.cancel.take().map(End::Cancel);
        let fail = self.fail.take().map(End::Fail);
        cancel.or(fail).or_else(|| self.to.take().map(End::Give))
    }
}

#[derive(Debug, PartialEq, Deserialize)]
#[serde(untagged)]
pub enum Claim {
    Item(String),
    Shown {
        item: String,
        evidence: Option<String>,
    },
}

impl Claim {
    pub fn item(&self) -> &str {
        match self {
            Self::Item(item) | Self::Shown { item, .. } => item,
        }
    }

    /// The same of the item `id`.
    pub fn of(self, id: &str) -> Self {
        let evidence = match self {
            Self::Item(_) => None,
            Self::Shown { evidence, .. } => evidence,
        };
        Self::Shown {
            item: id.to_owned(),
            evidence,
        }
    }
}

#[derive(Debug, PartialEq, Deserialize)]
pub struct Verdict {
    pub item: String,
    pub ok: bool,
    pub shown: String,
}

#[derive(Debug, PartialEq, Deserialize)]
pub struct Note {
    pub text: String,
    pub when: Option<String>,
}

pub fn schema() -> Value {
    let text = json!({ "type": "string" });
    let texts = json!({ "type": "array", "items": text });
    let number = json!({ "type": "integer" });
    let kinds = json!({ "enum": Kind::ALL.map(Kind::as_str) });
    let each = |required: Value, properties: Value| {
        json!({ "type": "array", "items": {
            "type": "object", "required": required, "properties": properties
        } })
    };
    json!({
        "type": "object",
        "properties": {
            "add": each(json!(["text", "kind"]), json!({
                "text": text, "kind": kinds, "words": text, "rank": number, "check": text,
                "within": number, "effort": text, "needs": texts, "found": text, "to": text,
                "paths": texts, "evidence": text
            })),
            "set": each(json!(["item"]), json!({
                "item": text, "kind": text, "rank": number, "check": text, "within": number,
                "effort": text, "more": text, "needs": texts, "status": text, "hold": text, "fail": text, "cancel": text, "to": text
            })),
            "start": text,
            "done": each(json!(["item"]), json!({ "item": text, "evidence": text })),
            "verify": each(
                json!(["item", "ok", "shown"]),
                json!({ "item": text, "ok": { "type": "boolean" }, "shown": text })
            ),
            "limit": number,
            "note": { "type": "object", "required": ["text"], "properties": { "text": text, "when": text } }
        }
    })
}
