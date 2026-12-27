//! What a check that passed still says. It holds until something that it looks at changes, so one
//! that is asked for again is answered from the log, and one that ran again for nothing is named.

use super::Note;
use super::formatted::formats;
use super::same::Red;
use crate::native::command::parts;
use crate::native::opinion::{FIRED, Shows, Step, Wants, Work, is_scratch, shows, words};
use crate::native::tools::resolve;
use crate::session::block::Block;
use crate::session::event::{Body, RunEnd};
use crate::session::reading::CHILD;

/// The rule that tests are chosen by what changed.
const CHOSEN: &str = "04.1";
/// The rule that a run on unchanged inputs is none.
pub const UNCHANGED: &str = "04.5";
/// How the answer to a check that was not run begins. Whoever asks again gets it run.
const NOT_RUN: &str = "Not run: ";
/// How often a session is told of idle checks: after that it knows, or has a reason.
const TOLD: usize = 3;
/// Beside a check, what only says something or cuts what it says.
const PLAIN: [&str; 9] = [
    "cd", "echo", "grep", "head", "printf", "sort", "tail", "true", "wc",
];

/// Whether a line does nothing but check, so that how the checks ended is all of its answer.
fn only_checks(command: &str) -> bool {
    let bare = command.replace("2>&1", "").replace("/dev/null", "");
    let is_plain = |part: &str| {
        let first = words(part).into_iter().next();
        first.is_none_or(|word| PLAIN.contains(&word.as_str()))
    };
    !bare.contains(['<', '`'])
        && !bare.replace("2>", "").contains('>')
        && !bare.contains("$(")
        && parts(command).iter().all(|part| match shows(part) {
            Shows::Lint | Shows::Test => !formats(part),
            _ => is_plain(part),
        })
}

/// Whether a line only lints and checks types: it changes nothing, and nothing that runs beside it
/// is in its way.
#[must_use]
pub fn only_lints(command: &str) -> bool {
    let kinds: Vec<Shows> = parts(command).iter().map(|part| shows(part)).collect();
    kinds.contains(&Shows::Lint) && !kinds.contains(&Shows::Test) && only_checks(command)
}

fn changed_files(step: &Step<'_>) -> bool {
    step.touched.iter().any(|one| !is_scratch(&one.path))
}

/// Whether a call may have changed what a check sees beside the project's files: a package, a
/// table, a server.
fn did_more(step: &Step<'_>) -> bool {
    let does = |part: &String| match shows(part) {
        Shows::Read | Shows::Lint | Shows::Test => false,
        _ => words(part).first().is_none_or(|program| program != "git"),
    };
    step.command()
        .is_some_and(|command| parts(command).iter().any(does))
}

/// Whether somebody else may have changed something after event `seq`: the person, who wrote, a
/// child, or whoever changed a file that this session has read.
fn others_since(work: &Work<'_>, seq: u64) -> bool {
    let mut since = work.events.iter().rev().take_while(|event| event.seq > seq);
    since.any(|event| match &event.body {
        Body::Said { .. } => true,
        Body::Told { key, .. } => key == crate::native::facts::FILE || key.starts_with(CHILD),
        _ => false,
    })
}

/// Whether a call ran its line to the end, and all is well by it.
fn passed(work: &Work<'_>, step: &Step<'_>) -> bool {
    *step.how == RunEnd::Ok && work.still_runs(step).is_none() && !step.said().starts_with(NOT_RUN)
}

/// Whether a call that did not end well had a check of `command` in it: what passed before that is
/// in doubt.
fn casts_doubt(step: &Step<'_>, command: &str) -> bool {
    let is_in = |one: &str, other: &str| Red::of(one).each().any(|mut check| check.is_over(other));
    *step.how != RunEnd::Ok
        && step
            .command()
            .is_some_and(|ran| is_in(ran, command) || is_in(command, ran))
}

/// The answer to a line of checks that all passed, with nothing changed since. Once: what lies
/// outside the project may be different, and whoever asks again knows why.
#[must_use]
pub fn answer(work: &Work<'_>, command: &str) -> Option<String> {
    if !only_checks(command) {
        return None;
    }
    let mut left = Red::of(command);
    for step in work.steps().iter().rev() {
        if step.said().starts_with(NOT_RUN) {
            if step.command().is_some_and(|c| Red::of(command).is_over(c)) {
                return None;
            }
            continue;
        }
        if passed(work, step) && step.command().is_some_and(|c| left.is_over(c)) {
            let number = step.shown.iter().find_map(|block| match block {
                Block::Output { pile, .. } => Some(format!(" (#{})", pile.as_str())),
                _ => None,
            });
            return (!others_since(work, step.seq)).then(|| {
                format!(
                    "{NOT_RUN}this has passed{} and nothing has changed since, so it still holds. If something outside the project's files is different now, send it once more and it runs.",
                    number.unwrap_or_default()
                )
            });
        }
        let is_new = changed_files(step) || did_more(step) || casts_doubt(step, command);
        if is_new || work.still_runs(step).is_some() {
            return None;
        }
    }
    None
}

/// Checks ran again that had passed, with nothing changed in their folder since.
pub(super) fn check(work: &Work<'_>, now: &Step<'_>) -> Option<Note> {
    let command = now.command().filter(|_| *now.how == RunEnd::Ok)?;
    let is_told = |body: &Body| matches!(body, Body::Told { key, .. } if key.strip_prefix(FIRED) == Some(CHOSEN));
    if work.events.iter().filter(|e| is_told(&e.body)).count() >= TOLD {
        return None;
    }
    let all = Red::of(command).each();
    let idle: Vec<String> = all
        .filter(|one| held(work, now, one))
        .map(|one| one.name())
        .collect();
    (!idle.is_empty()).then(|| {
        let text = format!(
            "{} had passed, and no file in its folder has changed since, so that still held. After a change run the checks of the folders it touched.",
            idle.join(", ")
        );
        Note::new(CHOSEN, Wants::Leave, idle, text)
    })
}

/// Whether one check of `now` had passed, with nothing changed in its folder since.
fn held(work: &Work<'_>, now: &Step<'_>, one: &Red) -> bool {
    let folder = resolve(work.cwd, one.folder());
    let is_in = |step: &Step<'_>| {
        let mut files = step.touched.iter().filter(|t| !is_scratch(&t.path));
        files.any(|t| work.cwd.join(&t.path).starts_with(&folder))
    };
    if is_in(now) {
        return false;
    }
    for step in work.steps().iter().rev() {
        if passed(work, step) && step.command().is_some_and(|c| one.clone().is_over(c)) {
            return !others_since(work, step.seq);
        }
        if is_in(step) || did_more(step) || casts_doubt(step, now.command().unwrap_or_default()) {
            return false;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::super::super::testkit::Log;
    use super::*;

    const LINT: &str = "cd api && ruff check src 2>&1 | tail -5";

    #[test]
    fn a_check_that_passed_is_answered_from_the_log_once() {
        let mut log = Log::new();
        assert_eq!(answer(&log.work(), LINT), None, "it never ran");
        log.edit("api/a.py", None, "a");
        log.shell(LINT, 0, "");
        log.shell("git add api && git status", 0, "");
        let said = answer(&log.work(), "cd api && ruff check src").expect("it passed");
        for other in [
            "cd web && ruff check src",
            "cd api && ruff check src --fix",
            "cd api && ruff check src > out.txt",
            "cd api && ruff check src; cat a.py",
            "cd api && ruff check src && mypy",
            "cd api && ruff check src && python run.py",
        ] {
            assert_eq!(answer(&log.work(), other), None, "{other}");
        }
        log.shell(LINT, 0, &said);
        assert_eq!(answer(&log.work(), LINT), None, "asked for once more");
    }

    #[test]
    fn whatever_may_have_changed_something_ends_an_answer() {
        type Then = fn(&mut Log);
        const RUN: &str = "cargo test parse";
        let then: [(Then, bool); 9] = [
            (|log| drop(log.edit("web/b.ts", None, "b")), false),
            (|log| drop(log.edit("tmp/note.md", None, "b")), true),
            (|log| drop(log.shell("pip install x", 0, "")), false),
            (|log| drop(log.shell("ls api", 0, "")), true),
            (|log| drop(log.shell("cargo test lex", 1, "1 failed")), true),
            (|log| drop(log.shell(RUN, 1, "1 failed")), false),
            (|log| drop(log.shell("cargo test", 1, "1 failed")), false),
            (|log| log.said("I have put the table back."), false),
            (
                |log| {
                    log.push(Body::Told {
                        key: "file".into(),
                        value: serde_json::Value::Null,
                        text: "Somebody else has changed a.py".into(),
                        quoted: None,
                    });
                },
                false,
            ),
        ];
        for (at, (then, stands)) in then.into_iter().enumerate() {
            let mut log = Log::new();
            log.shell(RUN, 0, "3 passed");
            then(&mut log);
            assert_eq!(answer(&log.work(), RUN).is_some(), stands, "{at}");
        }
        let mut log = Log::new();
        log.shell(RUN, 1, "1 failed");
        assert_eq!(answer(&log.work(), RUN), None, "it failed");
    }

    /// What the note after a line that has just run is about.
    fn idle(log: &mut Log, run: &str) -> Vec<String> {
        let call = log.asked("shell", serde_json::json!({ "run": run }));
        log.ran(&call, RunEnd::Ok, "", vec![]);
        let work = log.work();
        let now = *work.steps().last().unwrap();
        let before = &log.events[..log.events.len() - 1];
        let before = Work::new(before, &log.piles, &log.cwd);
        check(&before, &now).map_or(vec![], |note| note.at)
    }

    #[test]
    fn checks_of_a_folder_where_nothing_changed_are_named_three_times() {
        let all = "cd api && ruff check src && mypy";
        let mut log = Log::new();
        log.edit("api/a.py", None, "a");
        assert_eq!(idle(&mut log, all), Vec::<String>::new(), "the first time");
        log.edit("web/b.ts", None, "b");
        assert_eq!(
            idle(&mut log, all),
            ["`ruff check` in api", "`mypy` in api"]
        );
        log.edit("api/a.py", Some("a"), "b");
        assert_eq!(idle(&mut log, "cd api && mypy"), Vec::<String>::new());
        assert_eq!(
            idle(&mut log, all),
            ["`mypy` in api"],
            "ruff has something new"
        );
        for _ in 0..TOLD {
            log.push(crate::native::opinion::fired(CHOSEN, Wants::Leave, &[], ""));
        }
        assert_eq!(
            idle(&mut log, all),
            Vec::<String>::new(),
            "it has been told"
        );
    }

    #[test]
    fn only_what_lints_runs_beside_others() {
        let lints = [LINT, "npm run lint", "mypy && basedpyright 2>/dev/null"];
        assert!(lints.into_iter().all(only_lints));
        let others = [
            "ruff check --fix .",
            "ruff format . && ruff check .",
            "ruff check . && cargo test parse",
            "ls",
            "cargo build",
            "mypy > types.txt",
        ];
        assert_eq!(others.into_iter().find(|run| only_lints(run)), None);
    }
}
