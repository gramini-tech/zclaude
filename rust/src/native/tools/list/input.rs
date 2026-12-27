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
    #[serde(default, deserialize_with = "one_or_many")]
    pub fail: Vec<End>,
    #[serde(default, deserialize_with = "one_or_many")]
    pub cancel: Vec<End>,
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
    #[serde(default, deserialize_with = "one_or_many")]
    pub needs: Vec<String>,
    pub found: Option<String>,
    /// Of an item for a child: what it may change for it beside its own.
    #[serde(default, deserialize_with = "one_or_many")]
    pub paths: Vec<String>,
    /// The child whose it is to be, or `lead`.
    pub to: Option<String>,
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
    Set(Set),
    Start(String),
    Verify(Verdict),
    Fail(End),
    Cancel(End),
    Done(Claim),
    Limit(u32),
    Note(Note),
}

impl Input {
    /// What it says beside the items to add.
    pub fn steps(self) -> (Vec<Add>, Vec<Step>) {
        let steps = (self.set.into_iter().map(Step::Set))
            .chain(self.start.map(Step::Start))
            .chain(self.verify.into_iter().map(Step::Verify))
            .chain(self.fail.into_iter().map(Step::Fail))
            .chain(self.cancel.into_iter().map(Step::Cancel))
            .chain(self.done.into_iter().map(Step::Done))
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
    pub needs: Option<Vec<String>>,
    /// What is in the way; empty when it is gone.
    pub hold: Option<String>,
    pub to: Option<String>,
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

#[derive(Debug, PartialEq, Deserialize)]
pub struct Verdict {
    pub item: String,
    pub ok: bool,
    pub shown: String,
}

#[derive(Debug, PartialEq, Deserialize)]
pub struct End {
    pub item: String,
    pub why: String,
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
    let end = each(json!(["item", "why"]), json!({ "item": text, "why": text }));
    json!({
        "type": "object",
        "properties": {
            "add": each(json!(["text", "kind"]), json!({
                "text": text, "kind": kinds, "words": text, "rank": number, "check": text,
                "within": number, "needs": texts, "found": text, "to": text, "paths": texts
            })),
            "set": each(json!(["item"]), json!({
                "item": text, "kind": text, "rank": number, "check": text, "within": number,
                "needs": texts, "hold": text, "to": text
            })),
            "start": text,
            "done": each(json!(["item"]), json!({ "item": text, "evidence": text })),
            "verify": each(
                json!(["item", "ok", "shown"]),
                json!({ "item": text, "ok": { "type": "boolean" }, "shown": text })
            ),
            "fail": end, "cancel": end,
            "limit": number,
            "note": { "type": "object", "required": ["text"], "properties": { "text": text, "when": text } }
        }
    })
}
