//! What a call's result shows of a rule that is being broken: each check is a small function over
//! the log that runs after a call and adds at most one line, with its rule's number, to the
//! result. That a check's status is not lost in a pipe needs no code here: `shell` runs with
//! `pipefail` and shows the real one.

use serde_json::Value;

use self::same::Red;
use super::gates::{places, references};
use super::{
    Shows, Step, Wants, Work, fired, is_check, is_scratch, prose, shows, shows_line, words,
};
use crate::native::command::parts;
use crate::native::tools::Done;
use crate::session::block::Block;
use crate::session::event::{Body, Call, ListChange, RunEnd, Was};
use crate::session::ids::ItemId;
use crate::session::reading::Glance;

mod same;

/// How many lines and names are shown.
pub const SHOWN: usize = 5;

/// One line that a check adds to a call's result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    pub rule: &'static str,
    pub wants: Wants,
    /// What it is about: a check's command, or a file.
    pub at: Vec<String>,
    pub text: String,
}

impl Note {
    #[must_use]
    pub const fn new(rule: &'static str, wants: Wants, at: Vec<String>, text: String) -> Self {
        Self {
            rule,
            wants,
            at,
            text,
        }
    }

    /// The line the model reads.
    #[must_use]
    pub fn line(&self) -> String {
        format!("{}: {}", self.rule, self.text)
    }

    /// The record for the log, which `cdeck rules` counts; its line is in a call's result.
    #[must_use]
    pub fn body(&self) -> Body {
        fired(self.rule, self.wants, &self.at, "")
    }

    /// The record that also says the line, for a note that no call's result carries.
    #[must_use]
    pub fn told(&self) -> Body {
        fired(self.rule, self.wants, &self.at, &self.line())
    }
}

type Check = fn(&Work<'_>, &Step<'_>) -> Option<Note>;

const CHECKS: [Check; 8] = [
    two_fixes,
    test_never_red,
    loosened_test,
    raised_timeout,
    old_home,
    formatted_others,
    wide_rerun,
    prose::check,
];

/// What the checks say of a call that has just run and has no result in the log yet.
#[must_use]
pub fn after(work: &Work<'_>, call: &Call, done: &Done) -> Vec<Note> {
    let now = Step::now(work, call, done);
    CHECKS
        .iter()
        .filter_map(|check| check(work, &now))
        .collect()
}

fn is_failed(step: &Step<'_>) -> bool {
    matches!(
        step.how,
        RunEnd::Failed { .. } | RunEnd::TimedOut | RunEnd::Unknown
    )
}

fn cut(text: &str, max: usize) -> String {
    text.trim().chars().take(max).collect()
}

/// The same check fails a third time with edits between.
fn two_fixes(work: &Work<'_>, now: &Step<'_>) -> Option<Note> {
    let key = now.key()?;
    if !is_failed(now) || shows_line(&key) < Shows::Build {
        return None;
    }
    let (mut fails, mut edited) = (0, false);
    for step in work.steps() {
        if step.key().as_ref() == Some(&key) {
            if !is_failed(step) {
                fails = 0;
            } else if fails == 0 || edited {
                fails += 1;
            }
            edited = false;
        } else {
            edited |= step.touched.iter().any(|t| !is_scratch(&t.path));
        }
    }
    // Once: at the third.
    (fails == 2 && edited).then(|| {
        let text = format!(
            "`{key}` failed a third time with fixes between. Stop: write down what each attempt proved, measure the mechanism, then design the fix for the whole path."
        );
        Note::new("08.21", Wants::Leave, vec![key], text)
    })
}

/// A test written in this session closes an item, and no run of it ever failed.
fn test_never_red(work: &Work<'_>, now: &Step<'_>) -> Option<Note> {
    if now.name != "list" {
        return None;
    }
    let evidence = now.input.pointer("/close/evidence")?.as_str()?;
    let key = work.steps().get(work.find(evidence)?)?.key()?;
    let mut touched = work.steps().iter().flat_map(|s| s.touched);
    if shows_line(&key) != Shows::Test || !touched.any(|t| is_test_file(&t.path)) {
        return None;
    }
    let mut runs = work.steps().iter();
    let was_red = runs.any(|s| s.key().as_ref() == Some(&key) && is_failed(s));
    (!was_red).then(|| {
        let text = format!(
            "`{key}` was never seen red, so it proves nothing yet: break the code once, show that it fails with a named assertion, and put it back."
        );
        Note::new("04.11", Wants::Change, vec![key], text)
    })
}

fn is_test_file(path: &str) -> bool {
    let path = format!("/{}", path.to_lowercase());
    let name = path.rsplit('/').next().unwrap_or_default();
    let parts = ["/tests/", "/test/", "_test.", "_tests.", ".test.", "/spec/"];
    parts.iter().any(|p| path.contains(p)) || name.starts_with("test")
}

const ASSERTIONS: [&str; 13] = [
    "assert",
    "expect(",
    "expect.",
    "require.",
    "require_",
    "must_",
    "should",
    "fail(",
    "it(",
    "test(",
    "#[test]",
    "#[tokio::test]",
    "t.fatal",
];
const SKIPS: [&str; 11] = [
    "#[ignore",
    ".skip(",
    "xit(",
    "xdescribe(",
    ".todo(",
    "@disabled",
    "@skip",
    "mark.skip",
    "mark.xfail",
    ".only(",
    "skipif",
];
const TOLERANCES: [&str; 7] = [
    "tolerance",
    "epsilon",
    "delta",
    "approx",
    "threshold",
    "budget",
    "tol",
];
const TIMEOUTS: [&str; 9] = [
    "timeout", "deadline", "duration", "secs", "seconds", "_ms", "ttl", "sleep", "wait",
];

fn names_any(text: &str, words: &[&str]) -> bool {
    let text = text.to_lowercase();
    words.iter().any(|w| text.contains(w))
}

/// What a line says before its first number, and that number.
fn split(text: &str) -> Option<(&str, f64)> {
    let (before, rest) = text.split_at_checked(text.find(|c: char| c.is_ascii_digit())?)?;
    let end = rest.find(|c: char| !c.is_ascii_digit() && c != '.');
    let number = rest.get(..end.unwrap_or(rest.len()))?;
    Some((before.trim(), number.trim_end_matches('.').parse().ok()?))
}

/// Whether a line says what an old one said, with a higher number.
fn raises(old: &[(usize, String)], text: &str) -> bool {
    let Some((says, number)) = split(text) else {
        return false;
    };
    old.iter()
        .filter_map(|(_, old)| split(old))
        .any(|(said, was)| said == says && number > was)
}

/// After a red, an edit takes an assertion out of a test, raises a tolerance or adds a skip.
fn loosened_test(work: &Work<'_>, now: &Step<'_>) -> Option<Note> {
    if now.touched.is_empty() {
        return None;
    }
    let is_red = |s: &Step<'_>| is_failed(s) && s.shows() == Some(Shows::Test);
    if !work.steps().iter().any(is_red) {
        return None;
    }
    let asserts = |(_, text): &&(usize, String)| {
        let text = text.trim_start();
        ASSERTIONS.iter().any(|a| text.starts_with(a))
    };
    let changes = work.changes(now).into_iter();
    changes
        .filter(|c| is_test_file(&c.path))
        .find_map(|change| {
            let left = change.added.iter().filter(asserts).count();
            let gone = change.removed.iter().filter(asserts).nth(left);
            let loosens = |line: &(usize, String)| {
                if names_any(&line.1, &SKIPS) {
                    return Some("adds a skip");
                }
                (raises(&change.removed, &line.1) && names_any(&line.1, &TOLERANCES))
                    .then_some("raises a tolerance")
            };
            let mut added = change.added.iter();
            let (what, (line, text)) = gone
                .map(|line| ("takes an assertion out", line))
                .or_else(|| added.find_map(|line| Some((loosens(line)?, line))))?;
            let text = format!(
                "after a red, the edit to {} {what} (line {line}: `{}`). Fix the system, or say that its contract changes and change system and test together.",
                change.path,
                cut(text, 120)
            );
            Some(Note::new("04.7", Wants::Change, vec![change.path], text))
        })
}

/// Whether a command ran past its time: it was ended, or left to go on in the background.
fn went_long(step: &Step<'_>) -> bool {
    let is_meant = step.input.get("background") == Some(&Value::Bool(true));
    let goes_on = |b: &Block| matches!(b, Block::Output { exit: None, .. });
    *step.how == RunEnd::TimedOut
        || (step.name == "shell" && !is_meant && step.shown.iter().any(goes_on))
}

/// After a timeout, an edit raises a number on a timeout's line, or the same command is given
/// more seconds.
fn raised_timeout(work: &Work<'_>, now: &Step<'_>) -> Option<Note> {
    const ADVICE: &str =
        "Find what blocks and fix that; give it more time only when it rightly takes longer.";
    if !work.steps().iter().any(went_long) {
        return None;
    }
    let changes = work.changes(now);
    let raised = changes.iter().find_map(|change| {
        let mut added = change.added.iter();
        let line = added.find(|(_, t)| names_any(t, &TIMEOUTS) && raises(&change.removed, t))?;
        Some((&change.path, line))
    });
    if let Some((path, (line, text))) = raised {
        let text = format!(
            "a command ran past its time, and the edit to {path} raises the number on a timeout's line (line {line}: `{}`). {ADVICE}",
            cut(text, 120)
        );
        return Some(Note::new("02.19", Wants::Change, vec![path.clone()], text));
    }
    let key = now.key().filter(|_| now.name == "shell")?;
    let mut before = work.steps().iter().rev();
    let last = before.find(|s| s.key().as_ref() == Some(&key))?;
    let seconds = |s: &Step<'_>| s.input.get("seconds").and_then(Value::as_f64);
    (went_long(last) && seconds(now) > seconds(last)).then(|| {
        let text = format!("`{key}` ran past its time and was now given more. {ADVICE}");
        Note::new("02.19", Wants::Change, vec![key], text)
    })
}

/// A file was removed or moved and others still take it in.
fn old_home(work: &Work<'_>, now: &Step<'_>) -> Option<Note> {
    if now.name != "edit" {
        return None;
    }
    let skip: Vec<&str> = now.touched.iter().map(|t| t.path.as_str()).collect();
    let mut gone = now.touched.iter().filter(|t| t.after == Was::Absent);
    gone.find_map(|gone| {
        let found = references(work.cwd, &gone.path, &skip);
        (found.count > 0).then(|| {
            let text = format!(
                "{} is gone and is still named in {}: {}. Give every reader of the old home the new one.",
                gone.path,
                places(found.count),
                found.first.join(", ")
            );
            Note::new("02.21", Wants::Change, vec![gone.path.clone()], text)
        })
    })
}

/// The names of the tests that a run says failed.
fn failed_names(output: &str) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for line in output.lines().map(str::trim) {
        let after = ["FAILED ", "FAIL ", "\u{2716} ", "\u{2717} ", "not ok "];
        let name = line.split_once(" ... FAILED").map(|(name, _)| name);
        let name = name.or_else(|| {
            let rest = after.iter().find_map(|mark| line.strip_prefix(mark))?;
            rest.split(" - ").next()
        });
        let Some(name) = name.map(|n| cut(n, 100)) else {
            continue;
        };
        if !name.is_empty() && !names.contains(&name) {
            names.push(name);
        }
        if names.len() == SHOWN {
            break;
        }
    }
    names
}

/// Whether a part of a command lays files out anew.
fn formats(part: &str) -> bool {
    let all = words(part);
    let has = |word: &str| all.iter().any(|w| w == word);
    let mut all = all.iter().map(String::as_str);
    let mut program = all.next();
    if matches!(program, Some("npx" | "bunx" | "uvx" | "uv" | "pnpm")) {
        program = all.find(|w| !w.starts_with('-') && !matches!(*w, "run" | "exec"));
    }
    match program {
        Some("cargo" | "dart" | "go" | "deno") => (has("fmt") || has("format")) && !has("--check"),
        Some("rustfmt" | "black" | "isort") => !has("--check"),
        Some("ruff") => (has("format") && !has("--check")) || has("--fix"),
        Some("prettier" | "biome") => has("--write") || has("-w"),
        Some("eslint") => has("--fix"),
        Some("gofmt" | "goimports" | "shfmt") => has("-w"),
        Some("clang-format") => has("-i"),
        _ => false,
    }
}

/// A formatter wrote files that this work had not changed.
fn formatted_others(work: &Work<'_>, now: &Step<'_>) -> Option<Note> {
    let command = now.command()?;
    if !parts(command).iter().any(|part| formats(part)) {
        return None;
    }
    let ours = |path: &str| {
        let mut touched = work.steps().iter().flat_map(|s| s.touched);
        touched.any(|t| t.path == path)
    };
    let others = now.touched.iter().filter(|t| !ours(&t.path));
    let others: Vec<String> = others.map(|t| t.path.clone()).collect();
    let count = match others.len() {
        0 => return None,
        1 => "a file".to_owned(),
        n => format!("{n} files"),
    };
    let shown: Vec<&str> = others.iter().take(SHOWN).map(String::as_str).collect();
    let text = format!(
        "the formatter changed {count} that this work had not touched ({}): take that back, and name your own files to it.",
        shown.join(", ")
    );
    Some(Note::new("02.25", Wants::Change, others, text))
}

/// Whether a line runs every test there is, and nothing besides.
#[must_use]
pub fn is_whole(command: &str) -> bool {
    let parts = parts(command);
    let mut tests = parts.iter().filter(|p| shows(p) != Shows::Read).peekable();
    tests.peek().is_some()
        && tests.all(|part| {
            let all = words(part);
            let mut rest = all.iter().map(String::as_str).skip(1);
            let known: &[&str] = match all.first().map(String::as_str) {
                Some("cargo") => &["test", "nextest", "run"],
                Some("go") => return shows(part) == Shows::Test && !part.contains("-run"),
                Some("npm" | "pnpm" | "yarn" | "bun") => &["test", "t"],
                Some("python" | "python3") => &["pytest", "unittest"],
                Some("pytest" | "jest" | "vitest" | "mocha" | "phpunit" | "rspec") => &[],
                _ => return false,
            };
            shows(part) == Shows::Test && rest.all(|a| a.starts_with('-') || known.contains(&a))
        })
}

/// A whole suite runs again after a failure.
fn wide_rerun(work: &Work<'_>, now: &Step<'_>) -> Option<Note> {
    let key = now.key().filter(|key| is_whole(key))?;
    let mut before = work.steps().iter().rev();
    let red = before
        .find(|s| s.shows() == Some(Shows::Test))
        .filter(|s| is_failed(s))?;
    let failed = failed_names(&red.said());
    let named = if failed.is_empty() {
        String::new()
    } else {
        format!(" ({})", failed.join(", "))
    };
    let text = format!(
        "the whole suite ran again after `{}` failed{named}: run the failed ones, and the tests whose inputs the fix changed.",
        red.key().unwrap_or_default()
    );
    Some(Note::new("04.5", Wants::Leave, vec![key], text))
}

/// The checks that failed in this turn, and for which none that passed after answers. One that
/// failed again in other words stands for both.
fn left_red(work: &Work<'_>) -> Vec<String> {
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
    red.into_iter().map(|(key, _)| key).collect()
}

/// What was listed in this turn, is still open and is not named in the final message (01.27).
#[must_use]
pub fn left_open(work: &Work<'_>, message: &str) -> Option<Note> {
    let glance = Glance::of(work.events.iter().copied());
    let list = glance.list();
    let mut open = Vec::new();
    for event in &work.events {
        if let Body::Listed {
            item,
            change: ListChange::Add { text, .. },
        } = &event.body
            && event.seq > work.turn_since()
            && list.get(item).is_some_and(|i| i.end.is_none())
            && !message.contains(&item.0)
        {
            open.push(format!("{item}: {}", cut(text, 120)));
        }
    }
    (!open.is_empty()).then(|| {
        let text = format!(
            "still open from this message: {}. Finish and close each, or say in your reply, by its number, why it stays open.",
            open.join("; ")
        );
        Note::new("01.27", Wants::Change, vec![], text)
    })
}

/// What is put on the list for the checks that a turn leaves failing, with the record of each
/// (00.1). Asked before the turn's end is written.
#[must_use]
pub fn red_behind(work: &Work<'_>) -> Vec<Body> {
    let glance = Glance::of(work.events.iter().copied());
    let list = glance.list();
    let is_listed = |check: &String| {
        let mut open = list.values().filter(|i| i.end.is_none());
        open.any(|i| i.text.contains(check))
    };
    left_red(work)
        .into_iter()
        .filter(|check| !is_listed(check))
        .enumerate()
        .flat_map(|(n, check)| {
            let id = format!("i{}", list.len() + 1 + n);
            let said = format!("`{check}` still fails, so it is on the list as {id}.");
            let add = Body::Listed {
                item: ItemId(id),
                change: ListChange::Add {
                    text: format!("`{check}` fails: make it pass."),
                    question: false,
                },
            };
            [add, fired("00.1", Wants::Change, &[check], &said)]
        })
        .collect()
}

#[cfg(test)]
mod tests;
