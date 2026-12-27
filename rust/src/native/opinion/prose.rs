//! Prose that an edit or a commit message adds, read right after it for the marks of a text that
//! nobody wrote.

use super::checks::{Note, SHOWN};
use super::{Step, Wants, Work, clean, is_prose};
use crate::native::clean::words::at_once;

fn told<'a>(path: &str, lines: impl Iterator<Item = (usize, &'a str)>) -> Option<Note> {
    let (rule, what, at) = at_once(lines)?;
    let at: Vec<String> = at.iter().take(SHOWN).map(usize::to_string).collect();
    let text = format!("{path} has {what}, line {}: write it anew.", at.join(", "));
    Some(Note::new(rule, Wants::Change, vec![path.to_owned()], text))
}

#[must_use]
pub fn check(work: &Work<'_>, now: &Step<'_>) -> Option<Note> {
    let mut changes = work.changes(now).into_iter().filter(|c| is_prose(&c.path));
    let of_a_file = changes.find_map(|change| {
        let lines = change.added.iter().map(|(n, line)| (*n, line.as_str()));
        told(&change.path, lines)
    });
    of_a_file.or_else(|| {
        let message = clean::message(now.command()?, work.cwd)?;
        told("the commit message", (1..).zip(message.lines()))
    })
}
