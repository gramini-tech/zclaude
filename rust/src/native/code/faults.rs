//! The errors that a language server finds in a file.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// An error, as a session hears of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fault {
    pub line: u64,
    pub text: String,
}

/// What makes an error the same one after the lines before it have changed.
fn kind(one: &Value) -> (String, String) {
    let code = one.get("code").map(Value::to_string);
    let text = one.get("message").and_then(Value::as_str);
    (
        code.unwrap_or_default(),
        text.unwrap_or_default().to_owned(),
    )
}

/// Where a server does not say how bad something is, it is an error.
fn is_error(one: &Value) -> bool {
    one.get("severity")
        .and_then(Value::as_u64)
        .is_none_or(|severity| severity == 1)
}

/// The errors of `after` that `before` does not have, or not as often, by their lines.
#[must_use]
pub fn new(before: &[Value], after: &[Value]) -> Vec<Fault> {
    let mut known: HashMap<_, usize> = HashMap::new();
    for one in before.iter().filter(|one| is_error(one)) {
        *known.entry(kind(one)).or_default() += 1;
    }
    let is_new = |one: &&Value| match known.get_mut(&kind(one)) {
        Some(left) if *left > 0 => {
            *left -= 1;
            false
        }
        _ => true,
    };
    let fault = |one: &Value| {
        let line = one.pointer("/range/start/line").and_then(Value::as_u64)?;
        let text = one.get("message")?.as_str()?;
        Some(Fault {
            line: line + 1,
            text: text.to_owned(),
        })
    };
    let new = after.iter().filter(|one| is_error(one)).filter(is_new);
    let mut new: Vec<Fault> = new.filter_map(fault).collect();
    new.sort_by_key(|fault| fault.line);
    new
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_errors_that_were_not_there_are_new_wherever_their_lines_went() {
        let one = |line: u64, text: &str, severity: u64| {
            json!({ "message": text, "severity": severity, "code": "E1",
                "range": { "start": { "line": line } } })
        };
        let before = [one(3, "no such name", 1), one(9, "unused", 2)];
        let after = [
            one(12, "no such name", 1),
            one(7, "unused import", 2),
            one(6, "no such name", 1),
            json!({ "message": "bad", "range": { "start": { "line": 1 } } }),
        ];
        let new = new(&before, &after);
        let lines: Vec<(u64, &str)> = new.iter().map(|f| (f.line, f.text.as_str())).collect();
        assert_eq!(lines, [(2, "bad"), (7, "no such name")]);
    }
}
