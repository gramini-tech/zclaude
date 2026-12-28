//! What a call is about, in the few words that a person reads of it.

use std::fmt::Write as _;
use std::path::Path;

use serde_json::Value;

use super::look::operations;

/// The first words of what a tool was given: what a call is about, in one line. Paths in the
/// session's own folder are named from there.
#[must_use]
pub fn summary(input: &Value, folder: &Path) -> String {
    let said = [
        "run",
        "command",
        "path",
        "file_path",
        "pattern",
        "url",
        "query",
        "fetch",
        "search",
        "outcome",
        "question",
        "description",
    ]
    .iter()
    .find_map(|key| input.get(key).and_then(Value::as_str))
    .map(str::to_owned)
    .or_else(|| several(input))
    .unwrap_or_else(|| match input {
        Value::Null => String::new(),
        other => other.to_string(),
    });
    let line = said.lines().next().unwrap_or_default();
    let line = from_here(line, &folder.to_string_lossy());
    line.chars().take(100).collect()
}

/// `line` without the way to `folder` in front of what lies in it.
fn from_here(line: &str, folder: &str) -> String {
    if folder.len() < 2 {
        return line.to_owned();
    }
    let mut out = String::new();
    let mut rest = line;
    while let Some((before, after)) = rest.split_once(folder) {
        out.push_str(before);
        match after.chars().next() {
            Some('/' | '\\') => rest = after.get(1..).unwrap_or_default(),
            // Its own name, and not the start of a longer one.
            Some(next) if next.is_alphanumeric() || "-_.".contains(next) => {
                out.push_str(folder);
                rest = after;
            }
            _ => {
                out.push('.');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// A call that does several things at once, by what each is about.
fn several(input: &Value) -> Option<String> {
    let all = match input.get("changes").and_then(Value::as_array) {
        Some(changes) => changes.clone(),
        None if input.get("ops").is_some() => operations(input),
        None => return None,
    };
    let about = |one: &Value| {
        // `{"read":{"path"}}` or `{"path"}`.
        let inner = one.as_object().and_then(|o| o.values().next());
        ["path", "pattern", "question"].iter().find_map(|key| {
            let word = one.get(key).or_else(|| inner?.get(key))?;
            word.as_str().map(str::to_owned)
        })
    };
    let named: Vec<String> = all.iter().filter_map(about).collect();
    let mut out = named.iter().take(3).cloned().collect::<Vec<_>>().join(", ");
    if named.len() > 3 {
        let _ = write!(out, " and {} more", named.len() - 3);
    }
    (!out.is_empty()).then_some(out)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_call_is_summed_up_by_its_main_argument() {
        let here = Path::new("/w/site");
        assert_eq!(
            summary(&json!({"command":"cargo check\nmore"}), here),
            "cargo check"
        );
        assert_eq!(summary(&json!({"x":1}), here), r#"{"x":1}"#);
        let many = json!({"ops":[{"read":{"path":"a.rs"}},{"find":{"pattern":"fn x"}},
            {"list":{"path":"src"}},{"read":{"path":"b.rs"}}]});
        assert_eq!(summary(&many, here), "a.rs, fn x, src and 1 more");
        let edits = json!({"changes":[{"path":"a.rs","old":"x","new":"y"}]});
        assert_eq!(summary(&edits, here), "a.rs");
        assert_eq!(summary(&Value::Null, here), "");
        // What lies in its folder is named from there, and nothing else is changed.
        for (given, said) in [
            ("/w/site/src/a.rs", "src/a.rs"),
            ("/w/site", "."),
            ("ls /w/site && cat /w/site/b", "ls . && cat b"),
            ("/w/site-old/a.rs", "/w/site-old/a.rs"),
        ] {
            assert_eq!(summary(&json!({ "path": given }), here), said);
        }
    }
}
