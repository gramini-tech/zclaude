//! What was red: a test that never was proves nothing yet (04.11), and a check that still is when
//! the turn ends has to be said (14.2).

use serde_json::Value;

use super::same::Red;
use super::{Note, is_failed, named};
use crate::native::clean::is_test;
use crate::native::opinion::{Shows, Step, Wants, Work, is_check, shows_line};
use crate::session::list::{How, Item};
use crate::session::reading::Glance;

/// A test written in this session closes an item, and no run of it ever failed.
pub(super) fn never(work: &Work<'_>, now: &Step<'_>) -> Option<Note> {
    let mut touched = work.steps().iter().flat_map(|s| s.touched);
    if now.name != "list" || !touched.any(|t| is_test(&t.path)) {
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

/// What a call of `list` says its items are done with.
fn closed_with(input: &Value) -> impl Iterator<Item = &str> {
    let done = input.get("done");
    let all = done.and_then(Value::as_array).map(Vec::as_slice);
    let all = all.unwrap_or_else(|| done.map(std::slice::from_ref).unwrap_or_default());
    all.iter().filter_map(|one| one.get("evidence")?.as_str())
}

/// The command that `evidence` names, where it is a test.
fn test_of(work: &Work<'_>, evidence: &str) -> Option<String> {
    let key = work.steps().get(work.find(evidence)?)?.key()?;
    (shows_line(&key) == Shows::Test).then_some(key)
}

/// The checks that failed in this turn, and for which none that passed after answers: of each tool in
/// a folder the last line, since models spell the same check anew each time.
pub(super) fn left_red(work: &Work<'_>) -> Vec<String> {
    let mut red: Vec<(String, Red)> = Vec::new();
    for step in work.now() {
        let Some(key) = step.key().filter(|k| is_check(k)) else {
            continue;
        };
        let command = step.command().unwrap_or_default();
        red.retain_mut(|(r, left)| *r != key && !left.is_over(command));
        if is_failed(step) {
            red.push((key, Red::of(command)));
        }
    }
    let mut last: Vec<(String, String)> = Vec::new();
    for (key, left) in red {
        let name = Some(left.name()).filter(|n| !n.is_empty());
        let name = name.unwrap_or_else(|| key.clone());
        last.retain(|(other, _)| *other != name);
        last.push((name, key));
    }
    last.into_iter().map(|(_, key)| key).collect()
}

/// The checks that a turn leaves failing, as a line names them, without those that an open item of
/// the list is about.
#[must_use]
pub fn left_failing(work: &Work<'_>) -> Vec<String> {
    let glance = Glance::of(work.events.iter().copied());
    let is_listed = |check: &String| {
        let mut items = glance.list().items().iter();
        let is_about = |item: &Item| {
            let command = item.add.check().and_then(How::command);
            item.text().contains(check) || command.is_some_and(|own| own.contains(check))
        };
        items.any(|item| item.is_open() && is_about(item))
    };
    let left = left_red(work);
    let left = left.iter().map(|check| named(check));
    left.filter(|check| !is_listed(check)).collect()
}
