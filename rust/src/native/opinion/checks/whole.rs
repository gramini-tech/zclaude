//! Which commands run every test there is, and what such a run says failed.

use super::{SHOWN, Shows, cut, parts, shows, words};

/// Flags whose next word is their value, and says nothing of which tests run.
const VALUED: [&str; 15] = [
    "-F",
    "-c",
    "-j",
    "-n",
    "-o",
    "-p",
    "--deselect",
    "--features",
    "--ignore",
    "--jobs",
    "--maxWorkers",
    "--maxfail",
    "--package",
    "--reporter",
    "--timeout",
];
/// Folders that hold all the tests of a project.
const ALL: [&str; 7] = [".", "./", "src", "test", "tests", "test/", "tests/"];

/// Whether a run of Go names no test and all packages of its module; no package is that of the folder.
fn names_every_package(part: &str) -> bool {
    let is_all = |word: &String| matches!(word.as_str(), "./..." | "..." | "all");
    !part.contains("-run") && words(part).iter().any(is_all)
}

/// Whether one command of a line runs every test there is.
fn is_every_test(part: &str) -> bool {
    if shows(part) != Shows::Test {
        return false;
    }
    let all = words(part);
    let mut rest = all.iter().map(String::as_str);
    let program = rest.next().unwrap_or_default();
    if program == "go" {
        return names_every_package(part);
    }
    let known: &[&str] = match program {
        "cargo" => &["test", "nextest", "run"],
        "npm" | "pnpm" | "yarn" | "bun" => &["test", "t", "run"],
        "python" | "python3" => &["pytest", "unittest"],
        "vitest" => &["run"],
        "pytest" | "jest" | "mocha" | "phpunit" | "rspec" => &[],
        _ => return false,
    };
    // To Cargo such a word is a filter.
    let folders: &[&str] = if program == "cargo" { &[] } else { &ALL };
    while let Some(word) = rest.next() {
        let is_plain = word.starts_with('-') || word.contains('>');
        if VALUED.contains(&word) {
            rest.next();
        } else if !is_plain && !known.contains(&word) && !folders.contains(&word) {
            return false;
        }
    }
    true
}

/// Whether a line runs every test there is, and nothing besides.
#[must_use]
pub fn is_whole(command: &str) -> bool {
    let parts = parts(command);
    let mut tests = parts.iter().filter(|p| shows(p) != Shows::Read).peekable();
    tests.peek().is_some() && tests.all(|part| is_every_test(part))
}

/// Whether a line runs every test there is, whatever else it does.
#[must_use]
pub fn has_whole(command: &str) -> bool {
    parts(command).iter().any(|part| is_every_test(part))
}

/// The names of the tests that a run says failed.
#[must_use]
pub fn failed_names(output: &str) -> Vec<String> {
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
