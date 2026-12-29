//! What a line of a file is part of, by the names that a language server gives the parts.

use serde_json::Value;

/// What the protocol calls things that are too small to say where a line is: properties, fields,
/// variables, constants, and all that a value can be, down to the members of an enumeration.
const SMALL: [u64; 11] = [7, 8, 13, 14, 15, 16, 17, 18, 20, 21, 22];

/// A part of a file that has a name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mark {
    /// With the names of what it is in.
    pub name: String,
    /// The line that has its name; lines count from 1.
    at: u64,
    from: u64,
    to: u64,
}

/// The parts in an answer to `textDocument/documentSymbol`, in either of its forms.
#[must_use]
pub fn read(answer: &Value) -> Vec<Mark> {
    let mut all = Vec::new();
    for one in answer.as_array().into_iter().flatten() {
        let within = one.get("containerName").and_then(Value::as_str);
        gather(one, within.unwrap_or_default(), &mut all);
    }
    all
}

fn gather(one: &Value, within: &str, all: &mut Vec<Mark>) {
    let is_small = one
        .get("kind")
        .and_then(Value::as_u64)
        .is_some_and(|kind| SMALL.contains(&kind));
    let Some(mark) = mark(one, within).filter(|_| !is_small) else {
        return;
    };
    let parts = one.get("children").and_then(Value::as_array);
    for part in parts.into_iter().flatten() {
        gather(part, &mark.name, all);
    }
    all.push(mark);
}

fn mark(one: &Value, within: &str) -> Option<Mark> {
    let name = one.get("name")?.as_str()?;
    let line = |place: &str| one.pointer(place).and_then(Value::as_u64).map(|n| n + 1);
    let edge = |end: &str| {
        let whole = line(&format!("/range/{end}/line"));
        whole.or_else(|| line(&format!("/location/range/{end}/line")))
    };
    let from = edge("start")?;
    Some(Mark {
        name: if within.is_empty() {
            name.to_owned()
        } else {
            format!("{within} › {name}")
        },
        at: line("/selectionRange/start/line").unwrap_or(from),
        from,
        to: edge("end")?,
    })
}

/// The smallest part that `line` is in. The line that names a part says so itself, so there it is
/// what the part is in.
#[must_use]
pub fn around(all: &[Mark], line: u64) -> Option<&str> {
    let holds = |mark: &&Mark| mark.from <= line && line <= mark.to && mark.at != line;
    let smallest = all.iter().filter(holds).min_by_key(|m| m.to - m.from);
    smallest.map(|mark| mark.name.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn range(from: u64, to: u64) -> Value {
        json!({ "start": { "line": from }, "end": { "line": to } })
    }

    #[test]
    fn a_line_is_in_the_smallest_part_that_has_it_and_a_name_is_in_what_is_around_it() {
        let nested = json!([{
            "name": "impl Shop", "kind": 5, "range": range(0, 20), "selectionRange": range(0, 0),
            "children": [
                // A comment stands before it.
                { "name": "sell", "kind": 6, "range": range(2, 9), "selectionRange": range(4, 4),
                  "children": [{ "name": "n", "kind": 13, "range": range(5, 5) }] },
                { "name": "broken" },
            ],
        }]);
        let all = read(&nested);
        assert_eq!(
            around(&all, 6),
            Some("impl Shop › sell"),
            "not in the variable"
        );
        assert_eq!(around(&all, 5), Some("impl Shop"));
        assert_eq!(around(&all, 1), None);
        assert_eq!(around(&all, 40), None);

        let flat = json!([{ "name": "sell", "kind": 12, "containerName": "Shop",
            "location": { "uri": "x", "range": range(3, 4) } }]);
        assert_eq!(around(&read(&flat), 5), Some("Shop › sell"));
        assert_eq!(read(&Value::Null), vec![]);
    }
}
