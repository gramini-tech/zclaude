//! 04.2: every test there is runs once, when what was asked is built. The log shows whether that
//! is so, so no file has to say it. Again only where that takes no time. A line that was held here and is sent again runs: whoever does
//! that has a reason.

use std::path::Path;

use regex::Regex;

use super::line::{self, Run};
use super::{Held, Work, is_scratch, settings};
use crate::native::boot::project;
use crate::native::gate::act::Act;
use crate::native::opinion::Step;
use crate::native::opinion::checks::{failed_names, has_whole};
use crate::native::team;
use crate::session::block::say_all;
use crate::session::event::{Author, Body, RunEnd};

/// How each reason here begins, by which a held line is known again.
const ONCE: &str = "every test there is runs once";
/// Programs whose words are only words.
const SAYS: [&str; 6] = ["echo", "printf", "grep", "rg", "git", "cat"];
/// A run that takes no longer than this costs less than to be refused: that is a reply.
const CHEAP_MS: u64 = 60_000;
/// Words of the person's that are about the tests themselves.
const TESTS: [&str; 4] = ["test", "tests", "suite", "ci"];

/// What the project says of its own batteries, in `.cdeck/test_scope.toml`.
struct Batteries {
    wide: Vec<(Regex, String)>,
    allowed: Vec<Regex>,
}

impl Batteries {
    fn of(root: &Path) -> Self {
        let text = settings(root, "test_scope.toml");
        let rows = |name: &str| {
            project::rows(&text, name).into_iter().filter_map(|row| {
                let of = |key: &str| {
                    let found = row.iter().find(|(name, _)| name == key);
                    found.map(|(_, value)| project::text(value))
                };
                Some((Regex::new(&of("pattern")?).ok()?, of("reason")))
            })
        };
        let wide = rows("wide").map(|(pattern, reason)| {
            let reason = reason.unwrap_or_else(|| "the project's battery".to_owned());
            (pattern, reason)
        });
        Self {
            wide: wide.collect(),
            allowed: rows("allow").map(|(pattern, _)| pattern).collect(),
        }
    }

    /// Why the line is every test there is: by what it is, or by what the project says of it.
    fn whole(&self, root: &Path, command: &str) -> Option<&str> {
        let said = |run: &Run| run.script.is_none() && !SAYS.contains(&run.program());
        let runs = line::read(root, command).into_iter();
        let lines: Vec<String> = runs.filter(said).map(|run| run.words.join(" ")).collect();
        let matches = |pattern: &Regex| lines.iter().any(|l| pattern.is_match(l));
        if self.allowed.iter().any(matches) {
            return None;
        }
        let wide = self.wide.iter().find(|(pattern, _)| matches(pattern));
        let known = has_whole(command).then_some(ONCE);
        wide.map(|(_, reason)| reason.as_str()).or(known)
    }
}

/// A check that is only written down may be every test there is: it is run when the item is done.
pub(super) fn held(work: &Work<'_>, root: &Path, act: &Act, command: &str) -> Option<Held> {
    (!act.is_later).then(|| is_early(work, root, command))?
}

fn is_early(work: &Work<'_>, root: &Path, command: &str) -> Option<Held> {
    let batteries = Batteries::of(root);
    let reason = batteries.whole(root, command)?;
    if was_held(work, command) {
        return None;
    }
    let is_whole = |command: &str| batteries.whole(root, command).is_some();
    let why = not_yet(work, is_whole)?;
    let battery = if reason == ONCE {
        String::new()
    } else {
        format!(" (this is {reason})")
    };
    Some(Held::no("04.2", format!("{ONCE}, {why}{battery}")))
}

/// Why this is not the time for the one run, if it is not.
fn not_yet(work: &Work<'_>, is_whole: impl Fn(&str) -> bool) -> Option<String> {
    if let Some((id, outcome, _)) = team::at_work(&work.events).into_iter().next() {
        return Some(format!(
            "when all is built, and the child {id} is still at work ({outcome})"
        ));
    }
    let Some(first) = work.steps().iter().find(|step| has_changed(step)) else {
        let nothing = "when what was asked is built, and nothing has changed yet. Until then name the test files of what you change";
        return (!is_about_tests(work)).then(|| nothing.to_owned());
    };
    let since = first.seq.max(work.turn_since());
    let mut runs = work.steps().iter().rev();
    let last = runs.find(|step| {
        let has_run = matches!(step.how, RunEnd::Ok | RunEnd::Failed { .. });
        step.seq > since && has_run && step.command().is_some_and(&is_whole)
    })?;
    if ms_of(work, last).is_some_and(|ms| ms <= CHEAP_MS) {
        return None;
    }
    let failed = failed_names(&last.said());
    let found = match last.how {
        RunEnd::Ok => "and all of them passed".to_owned(),
        _ if failed.is_empty() => "and it failed".to_owned(),
        _ => format!("and these failed: {}", failed.join(", ")),
    };
    Some(format!(
        "and for this it has, {found}. Now run by name what failed and the tests of what you changed since; with those green that run stands. If a change since reaches everything, send this line again and it runs"
    ))
}

/// How long a call took.
fn ms_of(work: &Work<'_>, step: &Step<'_>) -> Option<u64> {
    let ended = work.events.iter().rev().find(|event| event.seq == step.seq);
    ended?.ms
}

fn has_changed(step: &Step<'_>) -> bool {
    step.touched.iter().any(|one| !is_scratch(&one.path))
}

/// Whether this very line was held here, and nothing has changed since.
fn was_held(work: &Work<'_>, command: &str) -> bool {
    let steps = work.steps().iter().rev();
    let mut since = steps.take_while(|step| !has_changed(step));
    since.any(|step| {
        let is_ours = matches!(step.how, RunEnd::Denied(why) if why.contains(ONCE));
        is_ours && step.command() == Some(command)
    })
}

/// Whether the person's last message speaks of the tests.
fn is_about_tests(work: &Work<'_>) -> bool {
    let mut said = work
        .events
        .iter()
        .rev()
        .filter_map(|event| match &event.body {
            Body::Said {
                by: Author::Owner { .. },
                content,
                ..
            } => Some(say_all(content).to_lowercase()),
            _ => None,
        });
    said.next().is_some_and(|text| {
        let mut words = text.split(|c: char| !c.is_alphanumeric());
        words.any(|word| TESTS.contains(&word))
    })
}

#[cfg(test)]
mod tests {
    use super::super::super::testkit::Log;
    use super::*;

    const ALL: &str = "cd api && cargo test 2>&1 | tail -5";

    fn why(log: &Log, command: &str) -> Option<String> {
        is_early(&log.work(), &log.cwd, command).map(|held| held.why)
    }

    fn refused(log: &mut Log, command: &str) {
        let why = why(log, command).expect("it is held");
        let call = log.asked("shell", serde_json::json!({ "run": command }));
        log.ran(&call, RunEnd::Denied(format!("{why} (04.2)")), "", vec![]);
    }

    #[test]
    fn all_tests_run_once_when_something_was_built() {
        let mut log = Log::new();
        log.said("Make the parser strict.");
        assert!(why(&log, ALL).is_some_and(|w| w.contains("nothing has changed yet")));
        log.edit("tmp/plan.md", None, "a draft");
        assert!(why(&log, ALL).is_some(), "a draft is no change");
        log.edit("src/a.rs", None, "a");
        assert_eq!(why(&log, ALL), None);
        assert_eq!(why(&log, "cargo test parse"), None);
        log.shell(ALL, 1, "test a::b ... FAILED");
        log.edit("src/a.rs", Some("a"), "b");
        let again = why(&log, "cargo test").expect("it has run");
        assert!(again.contains("these failed: test a::b"), "{again}");
        assert_eq!(why(&log, "cargo test a::b"), None);
        // The next thing that is asked for has its own.
        log.ended();
        log.said("Now the lexer.");
        log.edit("src/b.rs", None, "b");
        assert_eq!(why(&log, ALL), None);
    }

    #[test]
    fn the_projects_batteries_are_whole_runs_and_its_allowed_forms_are_not() {
        let mut log = Log::new();
        log.said("Make the parser strict.");
        assert_eq!(why(&log, "scripts/gate.sh"), None);
        std::fs::create_dir(log.cwd.join(".cdeck")).unwrap();
        let settings = "[[wide]]\npattern = 'gate\\.sh'\nreason = \"the full gate\"\n[[allow]]\npattern = \"--quick|^cargo\"\n";
        std::fs::write(log.cwd.join(".cdeck/test_scope.toml"), settings).unwrap();
        for command in ["scripts/gate.sh", "bash -c 'scripts/gate.sh'"] {
            let why = why(&log, command).expect(command);
            assert!(why.contains("the full gate"), "{why}");
        }
        for command in ["echo scripts/gate.sh", "scripts/gate.sh --quick", ALL, "ls"] {
            assert_eq!(why(&log, command), None, "{command}");
        }
    }

    #[test]
    fn who_sends_the_line_again_gets_it_run() {
        let mut log = Log::new();
        log.said("Make the parser strict.");
        refused(&mut log, ALL);
        assert!(why(&log, "cargo test").is_some(), "another line");
        assert_eq!(why(&log, ALL), None);
        log.edit("src/a.rs", None, "a");
        log.shell(ALL, 0, "ok");
        refused(&mut log, ALL);
        log.edit("src/a.rs", Some("a"), "b");
        assert!(why(&log, ALL).is_some(), "what was held is long past");
    }

    #[test]
    fn what_takes_less_than_a_refusal_may_run_again() {
        for (ms, may) in [(CHEAP_MS, true), (CHEAP_MS + 1, false)] {
            let mut log = Log::new();
            log.said("Make the parser strict.");
            log.edit("src/a.rs", None, "a");
            log.shell(ALL, 0, "ok");
            log.took(ms);
            assert_eq!(why(&log, ALL).is_none(), may, "{ms}");
        }
    }

    #[test]
    fn who_is_asked_about_the_tests_may_run_them() {
        let mut log = Log::new();
        log.said("Why is the test suite red?");
        assert_eq!(why(&log, ALL), None);
        log.said("Leave that. What does the parser do?");
        assert!(why(&log, ALL).is_some());
    }
}
