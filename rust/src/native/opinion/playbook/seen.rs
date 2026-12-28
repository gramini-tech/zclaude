//! What of a file was shown in the session, by any call.

use std::path::{Component, Path, PathBuf};

use serde_json::Value;

use super::text::{has_ending, paths_in};
use crate::native::command::parts;
use crate::native::opinion::{Step, Work, words};
use crate::native::tools::resolve;
use crate::native::tools::shell::WHOLE;
use crate::session::block::Block;
use crate::session::event::RunEnd;

/// What `look` writes when it shows a part of a file.
const CUT: [&str; 2] = ["[lines ", "more lines:"];

/// One name for a file however it is written.
pub(super) fn plain(cwd: &Path, path: &str) -> PathBuf {
    let mut out = PathBuf::new();
    for part in resolve(cwd, path).components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

pub(super) fn list_unread(work: &Work<'_>, root: &Path, name: &str, part: &str) -> Vec<String> {
    let named = paths_in(part);
    let files = named
        .iter()
        .filter(|p| has_ending(p) || root.join(p).is_file());
    let files: Vec<&String> = files.collect();
    if files.is_empty() {
        return vec![format!("{name:?} names no file")];
    }
    let said = files.into_iter().filter_map(|path| {
        let at = plain(root, path);
        if at.exists() {
            unread(work, path, &at)
        } else {
            Some(format!("{name:?} names `{path}`, which is not there"))
        }
    });
    said.collect()
}

/// Whether a file was not opened whole in this session, in words.
pub(super) fn unread(work: &Work<'_>, name: &str, at: &Path) -> Option<String> {
    let bytes = std::fs::read(at).ok()?;
    let lines = bytes.split_inclusive(|b| *b == b'\n').count() as u64;
    let steps = work.steps().iter().filter(|s| *s.how == RunEnd::Ok);
    let mut parts: Vec<(u64, u64)> = steps.flat_map(|s| reads(work.cwd, s, at)).collect();
    if parts.is_empty() {
        return Some(format!("`{name}` was not opened in this session"));
    }
    parts.sort_unstable();
    let covered = parts.iter().fold(0, |covered, (from, to)| {
        if *from <= covered + 1 {
            covered.max(*to)
        } else {
            covered
        }
    });
    (covered < lines).then(|| format!("only a part of `{name}` was opened: open the rest"))
}

/// The lines of the file `at` that a call showed.
fn reads(cwd: &Path, step: &Step<'_>, at: &Path) -> Vec<(u64, u64)> {
    if let Some(command) = step.command() {
        let is_shown = is_printed(cwd, step, command, at);
        return is_shown.then_some((1, u64::MAX)).into_iter().collect();
    }
    if step.name != "look" {
        return vec![];
    }
    let ops = crate::native::tools::look::operations(step.input);
    // Each has its block in its place, an error there being no `Code`; what a question found comes last.
    let ops = ops.into_iter().filter(|op| op.get("ask").is_none());
    let shown = ops.zip(step.shown);
    let shown = shown.filter_map(|(op, shown)| match shown {
        Block::Code { text, .. } => lines_of(op.get("read")?, text, cwd, at),
        _ => None,
    });
    shown.collect()
}

/// Whether a command printed the whole of it.
fn is_printed(cwd: &Path, step: &Step<'_>, command: &str, at: &Path) -> bool {
    let is_cat = |part: &String| {
        let words = words(part);
        words.first().is_some_and(|w| w == "cat") && words.iter().any(|w| plain(cwd, w) == at)
    };
    let is_whole = |b: &Block| matches!(b, Block::Output { len, .. } if *len <= WHOLE);
    step.shown.iter().any(is_whole) && parts(command).iter().any(is_cat)
}

/// The lines that reading a part of the file gave.
fn lines_of(read: &Value, text: &str, cwd: &Path, at: &Path) -> Option<(u64, u64)> {
    let path = read.get("path").and_then(Value::as_str);
    if path.is_none_or(|path| plain(cwd, path) != at) {
        return None;
    }
    let line = |key: &str| read.get(key).and_then(Value::as_u64);
    let from = line("from").unwrap_or(1).max(1);
    let last = text.lines().next_back().unwrap_or_default();
    let is_cut = last.starts_with('[') && CUT.iter().any(|mark| last.contains(mark));
    let to = if is_cut {
        (from + text.lines().count() as u64).saturating_sub(2)
    } else {
        line("to").unwrap_or(u64::MAX)
    };
    Some((from, to))
}
