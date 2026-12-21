//! What happens when a text changed on two machines since they last agreed.
//!
//! `MEMORY.md` is an index of one line per memory, so it merges three-way by line: a line
//! added on either side stays, a line removed on one side goes, and the order is the newer
//! side's with the older side's additions after it. A key of `settings.json` whose value is an
//! object merges three-way by key (`settings`): a key changed on one side is taken, one changed
//! on both keeps the newer and the other beside it as a conflict copy, and an array that is a
//! set (`paths::SET_ARRAYS`) merges like the index. Any other text keeps the newer version as
//! the file and the other beside it as a conflict copy; nothing is dropped.

use std::fmt::Write as _;

use serde_json::Value;

use super::paths;

/// A text as lines without their line endings; whether it ended with a newline.
#[must_use]
pub fn lines(text: &str) -> (Vec<String>, bool) {
    let trimmed = text.strip_suffix('\n').unwrap_or(text);
    let ended = trimmed.len() != text.len();
    (
        trimmed
            .split('\n')
            .map(|l| l.trim_end_matches('\r').to_owned())
            .collect(),
        ended,
    )
}

/// Lines back to a text: each on its own line, a final newline when either side had one.
#[must_use]
pub fn text_of(lines: &[String], newline: bool) -> String {
    let mut out = String::new();
    for line in lines {
        let _ = writeln!(out, "{line}");
    }
    if !newline && out.ends_with('\n') {
        out.pop();
    }
    out
}

/// Three-way merge by line of an index: `base` is what the two last agreed, `ours` this
/// machine's, `theirs` the other's, `theirs_newer` says whose order wins. Returns the merged
/// lines and how many lines came from each side.
#[must_use]
pub fn merge_index(
    base: &[String],
    ours: &[String],
    theirs: &[String],
    theirs_newer: bool,
) -> (Vec<String>, usize, usize) {
    let contains = |lines: &[String], line: &str| lines.iter().any(|l| l == line);
    let (newer, older) = if theirs_newer {
        (theirs, ours)
    } else {
        (ours, theirs)
    };
    let mut out: Vec<String> = Vec::new();
    let mut from_older = 0;
    // The newer side's order; a line the older side removed is gone.
    for line in newer {
        if contains(base, line) && !contains(older, line) {
            continue;
        }
        if !out.contains(line) {
            out.push(line.clone());
        }
    }
    // What the older side still holds: kept when it added it, gone when the newer side removed it.
    for line in older {
        if out.contains(line) || (contains(base, line) && !contains(newer, line)) {
            continue;
        }
        if !contains(base, line) {
            out.push(line.clone());
            from_older += 1;
        }
    }
    let from_newer = out.len() - from_older;
    (out, from_newer, from_older)
}

/// The union of two indexes that never agreed (a machine joining): ours in order, then theirs' additions.
#[must_use]
pub fn union_index(ours: &[String], theirs: &[String]) -> Vec<String> {
    let mut out = ours.to_vec();
    for line in theirs {
        if !out.contains(line) {
            out.push(line.clone());
        }
    }
    out
}

/// A settings value merged from two machines.
#[derive(Debug, Clone, PartialEq)]
pub struct Merged {
    pub value: Value,
    /// The keys changed on both sides, by their path from the root of the file (`env.FOO`);
    /// empty when every change was one side's.
    pub contested: Vec<String>,
}

/// `base` is what the two last agreed (as far as this machine could read it), `ours` this
/// machine's value of the key `key`, `theirs` the other's, `theirs_newer` whose edit was later.
/// Without a base (a machine joining, or one that lost the blob) a key one side holds is taken
/// from that side: the common case is a machine with something of its own to add.
#[must_use]
pub fn settings(
    base: Option<&Value>,
    ours: &Value,
    theirs: &Value,
    theirs_newer: bool,
    key: &str,
) -> Merged {
    let mut path = vec![key.to_owned()];
    let mut contested = Vec::new();
    let value = three(
        base,
        Some(ours),
        Some(theirs),
        theirs_newer,
        &mut path,
        &mut contested,
    )
    .unwrap_or_else(|| ours.clone());
    Merged { value, contested }
}

/// One key of a settings value, merged; `None` is the key gone. `path` is where the key sits,
/// for the set arrays and the report.
fn three(
    base: Option<&Value>,
    ours: Option<&Value>,
    theirs: Option<&Value>,
    theirs_newer: bool,
    path: &mut Vec<String>,
    contested: &mut Vec<String>,
) -> Option<Value> {
    if ours == theirs {
        return ours.cloned();
    }
    match (ours, theirs) {
        (Some(ours), Some(theirs)) => {
            if let (Some(o), Some(t)) = (ours.as_object(), theirs.as_object()) {
                let b = base.and_then(Value::as_object);
                let mut out = serde_json::Map::new();
                for key in keys_of(o, t) {
                    path.push(key.clone());
                    let merged = three(
                        b.and_then(|b| b.get(&key)),
                        o.get(&key),
                        t.get(&key),
                        theirs_newer,
                        path,
                        contested,
                    );
                    path.pop();
                    if let Some(merged) = merged {
                        out.insert(key, merged);
                    }
                }
                return Some(Value::Object(out));
            }
            if ours.is_array() && theirs.is_array() && paths::is_set_array(path) {
                let (o, t) = (ours.as_array()?, theirs.as_array()?);
                return Some(Value::Array(match base.and_then(Value::as_array) {
                    Some(b) => merge_set(b, o, t, theirs_newer),
                    None => union_set(o, t),
                }));
            }
            match base {
                Some(b) if ours == b => Some(theirs.clone()),
                Some(b) if theirs == b => Some(ours.clone()),
                _ => {
                    contested.push(path.join("."));
                    Some(if theirs_newer { theirs } else { ours }.clone())
                }
            }
        }
        // Changed on one side only: a key deleted there goes, one added or edited here stays
        // (a deletion against an edit: the edit is the newer intent, as for a file).
        (Some(ours), None) => {
            if base == Some(ours) {
                None
            } else {
                Some(ours.clone())
            }
        }
        (None, Some(theirs)) => {
            if base == Some(theirs) {
                None
            } else {
                Some(theirs.clone())
            }
        }
        (None, None) => None,
    }
}

/// The keys of both objects, ours first, in first-seen order.
fn keys_of(
    ours: &serde_json::Map<String, Value>,
    theirs: &serde_json::Map<String, Value>,
) -> Vec<String> {
    let mut keys: Vec<String> = ours.keys().cloned().collect();
    for key in theirs.keys() {
        if !keys.contains(key) {
            keys.push(key.clone());
        }
    }
    keys
}

/// Three-way merge of a set array: the newer side's order, a member the older side removed
/// gone, the older side's additions after.
#[must_use]
pub fn merge_set(
    base: &[Value],
    ours: &[Value],
    theirs: &[Value],
    theirs_newer: bool,
) -> Vec<Value> {
    let (newer, older) = if theirs_newer {
        (theirs, ours)
    } else {
        (ours, theirs)
    };
    let mut out: Vec<Value> = Vec::new();
    for item in newer {
        if base.contains(item) && !older.contains(item) {
            continue;
        }
        if !out.contains(item) {
            out.push(item.clone());
        }
    }
    for item in older {
        if !out.contains(item) && !base.contains(item) {
            out.push(item.clone());
        }
    }
    out
}

/// The union of two set arrays that never agreed: ours in order, then theirs' additions.
#[must_use]
pub fn union_set(ours: &[Value], theirs: &[Value]) -> Vec<Value> {
    let mut out = ours.to_vec();
    for item in theirs {
        if !out.contains(item) {
            out.push(item.clone());
        }
    }
    out
}
