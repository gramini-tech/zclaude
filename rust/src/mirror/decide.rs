//! What has to happen with one entry so that this machine and the store have the same, and which
//! accounts have another name in the store than here.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// How an entry was on both sides when they last agreed; `null`: not there. The two may differ in
/// what one of them does not know.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Agreed {
    pub here: Value,
    pub there: Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// It is the same on both sides.
    Same,
    /// Make this machine have what the store has.
    Take,
    /// Write into the store what this machine has.
    Give,
}

/// `here`: what this machine has, `null` for nothing. `there`: what the store has, `null` where it
/// was deleted, and `None` where nobody ever wrote it.
#[must_use]
pub fn step(here: &Value, there: Option<&Value>, agreed: Option<&Agreed>) -> Step {
    let is_same = here == there.unwrap_or(&Value::Null);
    match (there, agreed) {
        _ if is_same => Step::Same,
        (None, _) => Step::Give,
        (Some(_), None) => Step::Take,
        (Some(there), Some(agreed)) => match (*here == agreed.here, *there == agreed.there) {
            (true, true) => Step::Same,
            (true, false) => Step::Take,
            // Changed on both sides: what was edited there is kept over a deletion here.
            (false, false) if here.is_null() => Step::Take,
            _ => Step::Give,
        },
    }
}

/// The accounts of this machine that the store has under another name, each `(from, to)`. `here`:
/// every one with who it is, where that is known. `there`: what is new in the store.
#[must_use]
pub fn names(
    here: &BTreeMap<String, Option<String>>,
    there: &BTreeMap<String, Option<String>>,
) -> Vec<(String, String)> {
    let mut to_be: Vec<(String, String)> = Vec::new();
    for (name, who) in here.iter().filter(|(_, who)| who.is_some()) {
        let is_taken = |to: &str| to_be.iter().any(|(_, taken)| taken == to);
        let mut same = there.iter().filter(|(_, is)| *is == who);
        let to = same.find(|(to, _)| !is_taken(to));
        let to = to.filter(|_| there.get(name) != Some(who));
        to_be.extend(to.map(|(to, _)| (name.clone(), to.clone())));
    }
    while let Some(at) = to_be.iter().position(|(_, to)| stays(to, here, &to_be)) {
        to_be.remove(at);
    }
    to_be
}

/// Whether an account here has the name `to` and keeps it, so that no other one can get it.
fn stays(to: &str, here: &BTreeMap<String, Option<String>>, to_be: &[(String, String)]) -> bool {
    here.contains_key(to) && to_be.iter().all(|(from, _)| from != to)
}

#[cfg(test)]
#[path = "decide_tests.rs"]
mod tests;
