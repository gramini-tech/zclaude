//! 04.5: a whole suite that runs again after a failure, where the tests that failed would do.

use super::{Note, SHOWN, Shows, Step, Wants, Work, cut, is_failed, named, parts, shows, words};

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
pub(super) fn check(work: &Work<'_>, now: &Step<'_>) -> Option<Note> {
    let key = now.key().filter(|key| is_whole(key))?;
    let mut before = work.steps().iter().rev();
    let red = before
        .find(|s| s.shows() == Some(Shows::Test))
        .filter(|s| is_failed(s))?;
    let failed = failed_names(&red.said());
    let names = if failed.is_empty() {
        String::new()
    } else {
        format!(" ({})", failed.join(", "))
    };
    let text = format!(
        "the whole suite ran again after `{}` failed{names}: run the failed ones, and the tests whose inputs the fix changed.",
        named(&red.key().unwrap_or_default())
    );
    Some(Note::new("04.5", Wants::Leave, vec![key], text))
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
