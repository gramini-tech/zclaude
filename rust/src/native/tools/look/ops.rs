//! The operations of a `look`, out of whatever shape a model gives them.

use serde::Deserialize;
use serde_json::{Map, Value, json};

#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Op {
    Read(ReadOp),
    Find(FindOp),
    List(ListOp),
}

#[derive(Debug, Deserialize)]
pub(super) struct ReadOp {
    pub(super) path: String,
    pub(super) from: Option<u64>,
    pub(super) to: Option<u64>,
}

#[derive(Debug, Deserialize)]
pub(super) struct FindOp {
    pub(super) pattern: Option<String>,
    #[serde(rename = "in")]
    pub(super) within: Option<String>,
    pub(super) glob: Option<String>,
    pub(super) around: Option<usize>,
    pub(super) max: Option<usize>,
}

#[derive(Debug, Deserialize)]
pub(super) struct ListOp {
    pub(super) path: Option<String>,
    pub(super) depth: Option<usize>,
}

/// The words of an operation that is a question.
pub(super) fn question(op: &Value) -> Option<&Value> {
    op.get("ask")
}

/// Whether a call asks a small model to look.
#[must_use]
pub fn asks(input: &Value) -> bool {
    operations(input).iter().any(|op| question(op).is_some())
}

/// Each kind of operation: the word it is about, and what goes with it.
const KINDS: [(&str, &str, &[&str]); 4] = [
    ("read", "path", &["from", "to"]),
    ("find", "pattern", &["in", "glob", "around", "max"]),
    ("list", "path", &["depth"]),
    ("ask", "question", &["in"]),
];

/// The operations of a call, each as `{"read": {"path": ..}}` and its like: what the gate judges is
/// what runs, and whoever reads a call reads it here. Models put an operation's words beside it
/// or inside it, two operations into one entry, a list where one is meant, or one without a list.
#[must_use]
pub fn operations(input: &Value) -> Vec<Value> {
    let ops = match input.get("ops") {
        Some(Value::Array(ops)) => ops.clone(),
        Some(one) => vec![one.clone()],
        None => vec![input.clone()],
    };
    ops.into_iter().flat_map(apart).collect()
}

fn apart(op: Value) -> Vec<Value> {
    let op = named(op);
    let mut ops: Vec<Value> = KINDS.iter().flat_map(|kind| of_kind(&op, *kind)).collect();
    ops.extend(Some(op).filter(is_unnamed));
    ops
}

/// Whether an entry does not say which operation it is.
fn is_unnamed(op: &Value) -> bool {
    KINDS
        .iter()
        .all(|(kind, ..)| op.get(kind).is_none_or(Value::is_null))
}

/// An entry under the name of what it is meant as.
fn named(op: Value) -> Value {
    let kind = guessed(&op).filter(|_| is_unnamed(&op));
    match kind {
        Some(kind) => json!({ kind: op }),
        None => op,
    }
}

/// The operations of one kind in an entry, each with its words.
fn of_kind(op: &Value, (kind, about, with): (&str, &str, &[&str])) -> Vec<Value> {
    let given = match op.get(kind) {
        None | Some(Value::Null) => vec![],
        Some(Value::Array(all)) => all.clone(),
        Some(one) => vec![one.clone()],
    };
    let whole = |one| {
        let mut words = match one {
            Value::Object(words) => words,
            word => Map::from_iter([(about.to_owned(), word)]),
        };
        for key in with {
            let word = op.get(key).or_else(|| place_of(key, op, &words));
            if let Some(word) = word.cloned() {
                words.entry(*key).or_insert(word);
            }
        }
        json!({ kind: words })
    };
    given.into_iter().map(whole).collect()
}

/// Where a search looks, by the other name that models give it.
fn place_of<'a>(key: &str, op: &'a Value, words: &'a Map<String, Value>) -> Option<&'a Value> {
    let place = words.get("path").or_else(|| op.get("path"));
    place.filter(|_| key == "in")
}

/// What an entry that does not say it is meant as.
fn guessed(op: &Value) -> Option<&'static str> {
    let has = |key: &str| op.get(key).is_some();
    match op {
        Value::String(_) => Some("read"),
        _ if has("pattern") || has("glob") => Some("find"),
        _ if has("path") => Some("read"),
        _ => None,
    }
}

pub(super) fn op_of(op: Value) -> Result<Op, String> {
    serde_json::from_value(op).map_err(|error| {
        format!("each entry of `ops` has `read`, `find`, `list` or `ask`, such as {{\"read\": \"src/main.rs\"}}: {error}")
    })
}
