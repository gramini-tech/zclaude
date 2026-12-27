//! 04.11: a test that was never seen red proves nothing yet.

use serde_json::Value;

use super::{Note, is_failed, named};
use crate::native::opinion::{Shows, Step, Wants, Work, shows_line};

/// A test written in this session closes an item, and no run of it ever failed.
pub(super) fn never(work: &Work<'_>, now: &Step<'_>) -> Option<Note> {
    let mut touched = work.steps().iter().flat_map(|s| s.touched);
    if now.name != "list" || !touched.any(|t| is_test_file(&t.path)) {
        return None;
    }
    let was_red = |key: &String| {
        let mut runs = work.steps().iter();
        runs.any(|s| s.key().as_ref() == Some(key) && is_failed(s))
    };
    let mut tests = closed_with(now.input).filter_map(|evidence| test_of(work, evidence));
    tests.find(|key| !was_red(key)).map(|key| {
        let text = format!(
            "`{}` was never seen red, so it proves nothing yet: break the code once, show that it fails with a named assertion, and put it back.",
            named(&key)
        );
        Note::new("04.11", Wants::Change, vec![key], text)
    })
}

/// What a call of `list` closes its items with.
fn closed_with(input: &Value) -> impl Iterator<Item = &str> {
    let close = input.get("close");
    let all = close.and_then(Value::as_array).map(Vec::as_slice);
    let all = all.unwrap_or_else(|| close.map(std::slice::from_ref).unwrap_or_default());
    all.iter().filter_map(|one| one.get("evidence")?.as_str())
}

/// The command that `evidence` names, where it is a test.
fn test_of(work: &Work<'_>, evidence: &str) -> Option<String> {
    let key = work.steps().get(work.find(evidence)?)?.key()?;
    (shows_line(&key) == Shows::Test).then_some(key)
}

pub(super) fn is_test_file(path: &str) -> bool {
    let path = format!("/{}", path.to_lowercase());
    let name = path.rsplit('/').next().unwrap_or_default();
    let parts = ["/tests/", "/test/", "_test.", "_tests.", ".test.", "/spec/"];
    parts.iter().any(|p| path.contains(p)) || name.starts_with("test")
}
