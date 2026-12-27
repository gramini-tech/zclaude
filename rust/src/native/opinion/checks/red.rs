//! What was red: a test that never was proves nothing yet (04.11), and a check that still is when
//! the turn ends goes on the list (00.1).

use serde_json::Value;

use super::same::Red;
use super::{Note, is_failed, named};
use crate::model::kinds::Kind;
use crate::native::clean::is_test;
use crate::native::opinion::{Shows, Step, Wants, Work, fired, is_check, shows_line};
use crate::session::event::Body;
use crate::session::list::Added;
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

/// The one item that is put on the list for the checks that a turn leaves failing, and what the model
/// is told of it (00.1). Asked before the turn's end is written.
#[must_use]
pub fn red_behind(work: &Work<'_>) -> Option<(Added, Body)> {
    let glance = Glance::of(work.events.iter().copied());
    let is_listed = |check: &String| {
        let mut items = glance.list().items().iter();
        items.any(|item| item.is_open() && item.text().contains(check))
    };
    let left = left_red(work);
    let left = left.iter().map(|check| named(check));
    let left: Vec<String> = left.filter(|check| !is_listed(check)).collect();
    if left.is_empty() {
        return None;
    }
    let each: Vec<String> = left.iter().map(|check| format!("`{check}`")).collect();
    let each = each.join(", ");
    let said = format!(
        "failed, and no later run that covers as much has passed: {each}. It is on the list: run what is left of it, or say why it stays."
    );
    let add = Added::new(format!("Make pass: {each}")).of(Kind::Debugging);
    Some((add, fired("00.1", Wants::Change, &left, &said)))
}
