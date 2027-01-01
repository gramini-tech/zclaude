//! RFC 6902: what is otherwise between two JSON values, and how to make the second of the first.

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Operation {
    Add { path: String, value: Value },
    Remove { path: String },
    Replace { path: String, value: Value },
    Move { from: String, path: String },
    Copy { from: String, path: String },
    Test { path: String, value: Value },
}

/// What turns `before` into `after`, which stand at `path`: fields of objects, and what lists have
/// more or less at the end.
#[must_use]
pub fn between(path: &str, before: &Value, after: &Value) -> Vec<Operation> {
    let mut out = Vec::new();
    differ(path, before, after, &mut out);
    out
}

/// A key as a part of a path.
fn part(key: &str) -> String {
    key.replace('~', "~0").replace('/', "~1")
}

fn differ(path: &str, before: &Value, after: &Value, out: &mut Vec<Operation>) {
    match (before, after) {
        (Value::Object(old), Value::Object(new)) => fields_differ(path, old, new, out),
        (Value::Array(old), Value::Array(new)) => lists_differ(path, old, new, out),
        _ => out.extend((before != after).then(|| Operation::Replace {
            path: path.to_owned(),
            value: after.clone(),
        })),
    }
}

type Fields = serde_json::Map<String, Value>;

fn fields_differ(path: &str, old: &Fields, new: &Fields, out: &mut Vec<Operation>) {
    let gone = old.keys().filter(|key| !new.contains_key(*key));
    out.extend(gone.map(|key| Operation::Remove {
        path: format!("{path}/{}", part(key)),
    }));
    let both = new
        .iter()
        .filter_map(|(key, value)| Some((key, old.get(key)?, value)));
    // Most of a state stays as it is, and the name of a place costs more than the look at it.
    for (key, was, value) in both.filter(|(_, was, value)| was != value) {
        differ(&format!("{path}/{}", part(key)), was, value, out);
    }
    let come = new.iter().filter(|(key, _)| !old.contains_key(*key));
    out.extend(come.map(|(key, value)| Operation::Add {
        path: format!("{path}/{}", part(key)),
        value: value.clone(),
    }));
}

fn lists_differ(path: &str, old: &[Value], new: &[Value], out: &mut Vec<Operation>) {
    let both = old.iter().zip(new).enumerate();
    for (at, (was, value)) in both.filter(|(_, (was, value))| was != value) {
        differ(&format!("{path}/{at}"), was, value, out);
    }
    // From the end, so that no index moves under the next one.
    out.extend((new.len()..old.len()).rev().map(|at| Operation::Remove {
        path: format!("{path}/{at}"),
    }));
    out.extend(new.iter().skip(old.len()).map(|value| Operation::Add {
        path: format!("{path}/-"),
        value: value.clone(),
    }));
}

/// `value` with all of `operations` done, or why one cannot be.
pub fn applied(value: &Value, operations: &[Operation]) -> Result<Value, String> {
    let mut out = value.clone();
    for operation in operations {
        apply(&mut out, operation)?;
    }
    Ok(out)
}

fn missing(path: &str) -> String {
    format!("nothing is at {path}")
}

fn read(value: &Value, path: &str) -> Result<Value, String> {
    value.pointer(path).cloned().ok_or_else(|| missing(path))
}

fn apply(value: &mut Value, operation: &Operation) -> Result<(), String> {
    match operation {
        Operation::Add { path, value: new } => add(value, path, new.clone()),
        Operation::Remove { path } => remove(value, path).map(|_| ()),
        Operation::Replace { path, value: new } => {
            *value.pointer_mut(path).ok_or_else(|| missing(path))? = new.clone();
            Ok(())
        }
        Operation::Move { from, path } => {
            let moved = remove(value, from)?;
            add(value, path, moved)
        }
        Operation::Copy { from, path } => {
            let copied = read(value, from)?;
            add(value, path, copied)
        }
        Operation::Test { path, value: is } => (read(value, path)? == *is)
            .then_some(())
            .ok_or_else(|| format!("{path} is not what it should be")),
    }
}

/// What holds the place that `path` names, and the place's name in it.
fn holder<'a>(value: &'a mut Value, path: &str) -> Result<(&'a mut Value, String), String> {
    let (parent, key) = path.rsplit_once('/').ok_or_else(|| missing(path))?;
    let key = key.replace("~1", "/").replace("~0", "~");
    let parent = value.pointer_mut(parent).ok_or_else(|| missing(parent))?;
    Ok((parent, key))
}

fn add(value: &mut Value, path: &str, new: Value) -> Result<(), String> {
    if path.is_empty() {
        *value = new;
        return Ok(());
    }
    match holder(value, path)? {
        (Value::Object(fields), key) => {
            fields.insert(key, new);
            Ok(())
        }
        (Value::Array(list), key) => {
            let at = if key == "-" {
                Some(list.len())
            } else {
                key.parse().ok()
            };
            let at = at.filter(|at| *at <= list.len());
            list.insert(at.ok_or_else(|| missing(path))?, new);
            Ok(())
        }
        _ => Err(missing(path)),
    }
}

fn remove(value: &mut Value, path: &str) -> Result<Value, String> {
    let gone = match holder(value, path)? {
        (Value::Object(fields), key) => fields.remove(&key),
        (Value::Array(list), key) => key
            .parse()
            .ok()
            .filter(|at: &usize| *at < list.len())
            .map(|at| list.remove(at)),
        _ => None,
    };
    gone.ok_or_else(|| missing(path))
}
