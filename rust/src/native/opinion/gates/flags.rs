//! A command's arguments: git's verb past its options, and the flags that are given.

use std::path::PathBuf;

use super::line::Run;
use crate::native::tools::resolve;

/// Options of git whose value is the next word.
const GIT_VALUED: [&str; 6] = [
    "-C",
    "-c",
    "--git-dir",
    "--work-tree",
    "--namespace",
    "--exec-path",
];
/// A git command: what it does, with what, and in which folder.
pub(super) fn git(run: &Run) -> Option<(&str, &[String], PathBuf)> {
    if run.program() != "git" {
        return None;
    }
    let mut at = run.at.clone();
    let mut rest = run.args();
    while let Some((word, more)) = rest.split_first() {
        if !word.starts_with('-') {
            return Some((word, more, at));
        }
        rest = more;
        if GIT_VALUED.contains(&word.as_str()) {
            let (value, more) = rest.split_first()?;
            if word == "-C" {
                at = resolve(&at, value);
            }
            rest = more;
        }
    }
    None
}

/// Whether one of the arguments is a cluster of short flags that holds `flag`.
pub(super) fn has_short(args: &[String], flag: char) -> bool {
    args.iter().any(|a| {
        let letters = a.strip_prefix('-').unwrap_or_default();
        letters.chars().all(|c| c.is_ascii_alphabetic()) && letters.contains(flag)
    })
}

/// Whether one of the arguments is among `names`, with a value or without one.
pub(super) fn has_long(args: &[String], names: &[&str]) -> bool {
    args.iter()
        .any(|a| names.contains(&a.split('=').next().unwrap_or(a)))
}
