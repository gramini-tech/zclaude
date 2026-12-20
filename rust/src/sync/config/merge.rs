//! What happens when a text changed on two machines since they last agreed.
//!
//! `MEMORY.md` is an index of one line per memory, so it merges three-way by line: a line
//! added on either side stays, a line removed on one side goes, and the order is the newer
//! side's with the older side's additions after it. Any other text keeps the newer version as
//! the file and the other beside it as a conflict copy; nothing is dropped.

use std::fmt::Write as _;

/// A text as lines without their line endings; whether it ended with a newline.
#[must_use]
pub fn lines(text: &str) -> (Vec<String>, bool) {
    let trimmed = text.strip_suffix('\n').unwrap_or(text);
    let ended = trimmed.len() != text.len();
    (
        trimmed
            .split('\n')
            .map(|l| l.trim_end_matches('\r').to_owned())
            .collect(),
        ended,
    )
}

/// Lines back to a text: each on its own line, a final newline when either side had one.
#[must_use]
pub fn text_of(lines: &[String], newline: bool) -> String {
    let mut out = String::new();
    for line in lines {
        let _ = writeln!(out, "{line}");
    }
    if !newline && out.ends_with('\n') {
        out.pop();
    }
    out
}

/// Three-way merge by line of an index: `base` is what the two last agreed, `ours` this
/// machine's, `theirs` the other's, `theirs_newer` says whose order wins. Returns the merged
/// lines and how many lines came from each side.
#[must_use]
pub fn merge_index(
    base: &[String],
    ours: &[String],
    theirs: &[String],
    theirs_newer: bool,
) -> (Vec<String>, usize, usize) {
    let contains = |lines: &[String], line: &str| lines.iter().any(|l| l == line);
    let (newer, older) = if theirs_newer {
        (theirs, ours)
    } else {
        (ours, theirs)
    };
    let mut out: Vec<String> = Vec::new();
    let mut from_older = 0;
    // The newer side's order; a line the older side removed is gone.
    for line in newer {
        if contains(base, line) && !contains(older, line) {
            continue;
        }
        if !out.contains(line) {
            out.push(line.clone());
        }
    }
    // What the older side still holds: kept when it added it, gone when the newer side removed it.
    for line in older {
        if out.contains(line) || (contains(base, line) && !contains(newer, line)) {
            continue;
        }
        if !contains(base, line) {
            out.push(line.clone());
            from_older += 1;
        }
    }
    let from_newer = out.len() - from_older;
    (out, from_newer, from_older)
}

/// The union of two indexes that never agreed (a machine joining): ours in order, then theirs' additions.
#[must_use]
pub fn union_index(ours: &[String], theirs: &[String]) -> Vec<String> {
    let mut out = ours.to_vec();
    for line in theirs {
        if !out.contains(line) {
            out.push(line.clone());
        }
    }
    out
}
