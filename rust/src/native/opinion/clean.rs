//! The judge of a clean change, asked about this session's own work: before a commit takes it in,
//! and when a turn ends.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use super::checks::Note;
use super::{Wants, Work, asked, is_scratch, words};
use crate::model::kinds::Kind;
use crate::native::clean::tree::Of;
use crate::native::clean::{By, Change, Found, Limits, judge, words as prose};
use crate::native::command::parts;
use crate::native::tools::resolve;
use crate::native::undo;
use crate::session::block::say_all;
use crate::session::event::{Body, RunEnd};
use crate::session::list::{Added, How, Rank};
use crate::session::reading::Glance;

/// As many are told at once; what is left comes up at the next look.
const TOLD: usize = 12;

pub(super) fn is_commit(part: &str) -> bool {
    words(part).starts_with(&["git".into(), "commit".into()])
}

/// The message of a `git commit` on the command line: a here-document, the file that `-F` names,
/// or what `-m` quotes.
pub(super) fn message(command: &str, cwd: &Path) -> Option<String> {
    let is_one = parts(command).iter().any(|part| is_commit(part));
    let read = || {
        let file = command.split_once(" -F ")?.1.split_whitespace().next()?;
        std::fs::read_to_string(resolve(cwd, file)).ok()
    };
    let given = || {
        here_document(command)
            .or_else(read)
            .or_else(|| quoted(command))
    };
    is_one.then(given).flatten()
}

fn here_document(command: &str) -> Option<String> {
    let (mark, body) = command.split_once("<<")?.1.split_once('\n')?;
    let mark = mark.trim_matches(['-', ' ', '\'', '"']);
    let lines: Vec<&str> = body.lines().take_while(|l| l.trim() != mark).collect();
    Some(lines.join("\n"))
}

fn quoted(command: &str) -> Option<String> {
    let flags = [" -m ", " -am ", " --message ", " --message="];
    let (_, rest) = flags.iter().find_map(|flag| command.split_once(flag))?;
    let quote = rest.chars().next().filter(|c| matches!(c, '\'' | '"'))?;
    rest.get(1..)?.split(quote).next().map(str::to_owned)
}

/// The files that this session changed, below `top`.
pub(super) fn own(work: &Work<'_>, top: &Path) -> BTreeSet<String> {
    let touched = work.steps().iter().flat_map(|step| step.touched);
    let paths = touched.filter_map(|t| {
        let path = work.cwd.join(&t.path);
        Some(crate::model::spelling::worded(path.strip_prefix(top).ok()?))
    });
    paths.collect()
}

/// Whether the model was told this before, in this session.
fn was_told(work: &Work<'_>, found: &Found) -> bool {
    let says = |text: &str| text.contains(&found.what) && text.contains(&found.path);
    work.events.iter().any(|event| match &event.body {
        Body::Told { text, .. } => says(text),
        Body::Ran {
            how: RunEnd::Denied(why),
            ..
        } => says(why),
        Body::Ran { shown, .. } => says(&say_all(shown)),
        _ => false,
    })
}

/// What stands against the session's own part of the next commit: the first rule, and all of it in
/// words. What may have its reason holds a commit back once.
#[must_use]
pub fn at_commit(work: &Work<'_>, command: &str) -> Option<(&'static str, String)> {
    let all = parts(command);
    if !all.iter().any(|part| is_commit(part)) {
        return None;
    }
    let mut found = message(command, work.cwd).map_or_else(Vec::new, |m| prose::of_a_message(&m));
    if let Some(top) = undo::top(work.cwd) {
        found.extend(uncommitted(work, &top, &all));
    }
    found.retain(|one| !one.may_stay || !was_told(work, one));
    let first = found.first()?.rule;
    let mut lines: Vec<String> = found.iter().take(TOLD).map(Found::line).collect();
    if found.len() > TOLD {
        lines.push(format!("and {} more", found.len() - TOLD));
    }
    let why = "the change is not clean yet. Mend each, then commit; where one has a reason to stay, commit again and give the reason in your answer";
    Some((first, format!("{why}:\n{}", lines.join("\n"))))
}

fn uncommitted(work: &Work<'_>, top: &Path, parts: &[String]) -> Vec<Found> {
    let (own, takes_all) = (own(work, top), parts.iter().any(|part| adds_all(part)));
    let mut changes = Of::Now.changes(top).unwrap_or_default();
    changes.retain(|c| own.contains(&c.path) && (takes_all || !is_scratch(&c.path)));
    let staged = Of::Staged.changes(top).unwrap_or_default().into_iter();
    changes.extend(staged.filter(|c| !takes_all && is_scratch(&c.path) && own.contains(&c.path)));
    judged(work, top, &changes)
}

fn judged(work: &Work<'_>, root: &Path, changes: &[Change]) -> Vec<Found> {
    let by = By {
        asked: &asked::words(work),
        limits: &Limits::of(root),
        uses: &|names| Of::Now.uses(root, names),
    };
    judge(changes, &by)
}

/// Whether a `git add` takes in whatever is there.
fn adds_all(part: &str) -> bool {
    let all = words(part);
    let is_add = all.starts_with(&["git".into(), "add".into()]);
    is_add
        && all
            .iter()
            .any(|w| matches!(w.as_str(), "-A" | "--all" | "." | "tmp" | "tmp/"))
}

/// What this turn did to each file, from before its first change to after its last.
fn of_the_turn(work: &Work<'_>) -> Vec<Change> {
    let mut files: BTreeMap<&str, (Option<String>, Option<String>, bool)> = BTreeMap::new();
    for touched in work.now().flat_map(|step| step.touched) {
        let path = touched.path.as_str();
        let after = work.text(&touched.after);
        let is_gone = touched.after == crate::session::event::Was::Absent;
        let first = || {
            let was_there = touched.before != crate::session::event::Was::Absent;
            (
                work.text(&touched.before).filter(|_| was_there),
                None,
                false,
            )
        };
        let file = files.entry(path).or_insert_with(first);
        (file.1, file.2) = (after, is_gone);
    }
    let changes = files
        .into_iter()
        .filter_map(|(path, (before, after, is_gone))| {
            let is_ours = !is_gone && !is_scratch(path) && Path::new(path).is_relative();
            let after = after.filter(|_| is_ours)?;
            Some(Change::of_text(path.to_owned(), before, after))
        });
    changes.collect()
}

fn found_now(work: &Work<'_>) -> Vec<Found> {
    judged(work, work.cwd, &of_the_turn(work))
}

/// What a turn that would end has to mend first; each is told once.
#[must_use]
pub fn at_the_end(work: &Work<'_>) -> Vec<Note> {
    let new = found_now(work)
        .into_iter()
        .filter(|one| !was_told(work, one));
    let notes = new.take(TOLD).map(|one| {
        let text = format!("{}:{} {}", one.path, one.line, one.what);
        Note::new(one.rule, Wants::Change, vec![one.path], text)
    });
    notes.collect()
}

/// What stays all the same goes on the list, where the person sees it.
#[must_use]
pub fn left(work: &Work<'_>) -> Option<Added> {
    let glance = Glance::of(work.events.iter().copied());
    let list = glance.list().items();
    let is_listed = |one: &Found| list.iter().any(|item| item.text().contains(&one.what));
    let left = found_now(work)
        .into_iter()
        .filter(|one| was_told(work, one) && !is_listed(one));
    let lines: Vec<String> = left.take(TOLD).map(|one| one.line()).collect();
    (!lines.is_empty()).then(|| {
        let text = format!("Left as it is, though told: {}", lines.join("; "));
        Added {
            rank: Rank::LAST,
            ..Added::new(text).of(Kind::Refactoring).shown_by(How::User)
        }
    })
}

#[cfg(test)]
mod tests;
