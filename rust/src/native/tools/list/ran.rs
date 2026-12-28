//! Whether a check has been run, by whoever, and what that run still says of it.

use super::evidence::{changes_code, is_code};
use crate::native::opinion::{Step, Work, squeezed};
use crate::session::event::RunEnd;

/// Whether running `key` runs `check`, whose end is then that of the whole line.
pub fn runs(key: &str, check: &str) -> bool {
    let check = squeezed(check);
    let before = key.strip_suffix(check.as_str());
    before.is_some_and(is_ahead)
}

/// Whether a check that stands after `before` runs only where all of that went well.
fn is_ahead(before: &str) -> bool {
    before.is_empty() || before.ends_with("&& ")
}

/// Whether `line` ending well says that `check` did: it runs it, or runs it into something that
/// cuts what it prints. A pipe fails with any part of it.
#[must_use]
pub fn passes(line: &str, check: &str) -> bool {
    let (key, check) = (squeezed(line), &squeezed(check));
    let is_piped = |at: usize| {
        let (before, rest) = key.split_at(at);
        let rest = rest.get(check.len()..).unwrap_or_default().trim_start();
        let rest = rest.strip_prefix("2>&1").unwrap_or(rest).trim_start();
        is_ahead(before) && rest.starts_with("| ") && !rest.contains([';', '&', '`', '('])
    };
    let is_one_line = !line.trim().contains('\n');
    runs(&key, check)
        || (is_one_line
            && key
                .match_indices(check.as_str())
                .any(|(at, _)| is_piped(at)))
}

/// The files of the program that were changed, each with when that was seen.
pub fn changed<'a>(work: &'a Work<'_>) -> impl Iterator<Item = (u64, &'a str)> {
    let edited = work.steps().iter();
    let edited =
        edited.flat_map(|step| changes_code(step).into_iter().map(|path| (step.seq, path)));
    let rewritten = work.rewritten().filter(|(_, path)| is_code(path));
    edited.chain(rewritten)
}

/// The last run of `command` and whether it passed, where nothing that a program is made of has
/// changed since.
#[must_use]
pub fn last_run<'a>(work: &'a Work<'_>, command: &str) -> Option<(&'a Step<'a>, bool)> {
    let tells = |step: &&Step<'_>| {
        step.command().is_some_and(|line| {
            runs(&squeezed(line), command) || (step.has_passed() && passes(line, command))
        })
    };
    let step = work.steps().iter().rev().find(tells)?;
    if work.still_runs(step).is_some() || changed(work).any(|(seq, _)| seq > step.seq) {
        return None;
    }
    let is_over = matches!(step.how, RunEnd::Ok | RunEnd::Failed { .. });
    is_over.then(|| (step, step.has_passed()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::opinion::testkit::Log;

    const CHECK: &str = "cargo test a";

    #[test]
    fn a_line_runs_a_check_where_its_end_is_that_of_the_check() {
        assert!(runs("cargo test a", CHECK));
        assert!(runs("cd rust && cargo test a", CHECK));
        for other in [
            "cargo test ab",
            "cargo test a | tail",
            "xcargo test a",
            "cargo test a; true",
        ] {
            assert!(!runs(other, CHECK), "{other}");
        }
    }

    #[test]
    fn a_line_that_went_well_says_that_the_check_in_it_did_unless_that_could_fail_unseen() {
        for line in [
            "cargo test a",
            "cargo test a | tail -3",
            "cd rust && cargo  test a 2>&1 | grep -E 'FAIL|ok' | head",
        ] {
            assert!(passes(line, CHECK), "{line}");
        }
        for line in [
            "cargo test a > log 2>&1; echo $?",
            "cargo test a || true",
            "cargo test a | tail; true",
            "cargo test a | tail\necho done",
            "cargo test a | tail & wait",
            "true || cargo test a | tail",
            "cargo test ab | tail",
            "cargo test a --no-run | tail",
        ] {
            assert!(!passes(line, CHECK), "{line}");
        }
    }

    #[test]
    fn the_last_run_of_a_check_counts_until_something_changes() {
        let last = |log: &Log| last_run(&log.work(), CHECK).map(|(_, is_ok)| is_ok);
        let mut log = Log::new();
        log.edit("src/a.rs", None, "a");
        assert_eq!(last(&log), None);
        log.shell("cargo test a | tail", 1, "");
        assert_eq!(
            last(&log),
            None,
            "which part of the pipe failed is not known"
        );
        log.shell("cargo test a; echo done", 0, "1 failed\ndone");
        assert_eq!(last(&log), None, "its end is that of `echo`");
        log.shell("cargo test a 2>&1 | tail", 0, "");
        assert_eq!(last(&log), Some(true));
        log.shell(CHECK, 1, "");
        assert_eq!(last(&log), Some(false));
        log.shell(CHECK, 0, "");
        log.edit("src/a.rs", Some("a"), "b");
        assert_eq!(last(&log), None);
    }
}
