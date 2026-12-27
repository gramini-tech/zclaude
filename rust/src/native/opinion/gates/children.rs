//! What holds between a session and its children: each changes its own files, one writes with git,
//! and many need the person's word.

use std::path::{Path, PathBuf};

use super::{Held, Work, is_scratch, words};
use crate::native::command::parts;
use crate::native::gate::act::real;
use crate::native::team::{self, Brief};
use crate::native::tools::resolve;
use crate::session::event::{Author, Body, Event, RunEnd};

/// So many children need no word of the person's.
const CHILDREN: usize = 10;

/// What holds only a session that another one has started.
pub(super) fn of_a_child(
    work: &Work<'_>,
    held: impl FnOnce(&Brief) -> Option<Held>,
) -> Option<Held> {
    let opened = work.events.first().map(|event| &event.body);
    if !matches!(opened, Some(Body::Opened(opened)) if opened.parent.is_some()) {
        return None;
    }
    held(&Brief::of(work.events.iter().copied())?)
}

/// 06.6: a child changes what its brief names.
pub(super) fn kept_out(brief: &Brief, root: &Path, path: &Path, cwd: &Path) -> Option<Held> {
    if path.starts_with(real(&root.join(".git"))) {
        return Some(Held::no("05.4", GIT.to_owned()));
    }
    if brief.covers(path, cwd) {
        return None;
    }
    let paths = if brief.paths.is_empty() {
        "nothing".to_owned()
    } else {
        brief.paths.join(", ")
    };
    Some(Held::no(
        "06.6",
        format!(
            "this session was started to change {paths}: say in your answer what else has to change, and why"
        ),
    ))
}

/// 06.6, from the other side: what a child at work was given to change is its own until it answers.
pub(super) fn is_a_childs(work: &Work<'_>, path: &Path) -> Option<Held> {
    let shown = crate::model::spelling::worded(path.strip_prefix(work.cwd).unwrap_or(path));
    if is_scratch(&shown) {
        return None;
    }
    let is_inside = |own: &String| path.starts_with(real(&resolve(work.cwd, own)));
    let children = team::at_work(&work.events).into_iter();
    let (id, outcome, _) = { children }.find(|(.., paths)| paths.iter().any(is_inside))?;
    Some(Held::no(
        "06.6",
        format!(
            "the child {id} is at work there ({outcome}): `tell` it what has to change, or wait until it has answered"
        ),
    ))
}

const GIT: &str = "the session that started this one is the only one that writes with git: leave your changes in the files, and it commits them";

/// What git does that changes a repository.
const GIT_WRITES: [&str; 23] = [
    "add",
    "am",
    "apply",
    "checkout",
    "cherry-pick",
    "clean",
    "commit",
    "gc",
    "merge",
    "mv",
    "pull",
    "push",
    "rebase",
    "reset",
    "restore",
    "revert",
    "rm",
    "stash",
    "switch",
    "symbolic-ref",
    "tag",
    "update-ref",
    "worktree",
];

/// 05.4: one session writes the project's repository. What happens in another one, such as a
/// scratch repository of a test, is not held.
pub(super) fn git_is_the_parents(root: &Path, cwd: &Path, command: &str) -> Option<Held> {
    let mut at = cwd.to_owned();
    for part in parts(command) {
        let all = words(&part);
        let mut all = all.iter().map(String::as_str);
        match all.next() {
            Some("cd") => at = all.next().map_or_else(|| at.clone(), |to| resolve(&at, to)),
            Some("git")
                if written(&at, all).is_some_and(|at| real(&at).starts_with(real(root))) =>
            {
                return Some(Held::no("05.4", GIT.to_owned()));
            }
            _ => {}
        }
    }
    None
}

/// The folder whose repository a git command writes, from the words after `git`.
fn written<'a>(at: &Path, mut all: impl Iterator<Item = &'a str>) -> Option<PathBuf> {
    let mut here = at.to_owned();
    let verb = loop {
        match all.next()? {
            "-C" => here = resolve(at, all.next()?),
            "-c" => drop(all.next()),
            word if word.starts_with('-') => {}
            word => break word,
        }
    };
    let first = all.next();
    let only_shows = match verb {
        "stash" => matches!(first, Some("list" | "show")),
        "worktree" => first == Some("list"),
        "tag" => first.is_none_or(|word| matches!(word, "-l" | "--list" | "-n")),
        _ => false,
    };
    (GIT_WRITES.contains(&verb) && !only_shows).then_some(here)
}

/// 06.3: more than ten children for one thing the person asked for need their word.
pub(super) fn are_many(work: &Work<'_>) -> Option<Held> {
    let is_owners = |event: &&&Event| {
        matches!(
            &event.body,
            Body::Said {
                by: Author::Owner { .. },
                ..
            }
        )
    };
    let since = work
        .events
        .iter()
        .rev()
        .find(is_owners)
        .map_or(0, |e| e.seq);
    let steps = work.steps().iter().filter(|step| step.seq > since);
    let started = steps
        .filter(|step| step.name == "task" && step.input.get("start").is_some())
        .filter(|step| *step.how == RunEnd::Ok)
        .count();
    (started >= CHILDREN).then(|| {
        Held::ask(
            "06.3",
            format!("{started} children were started for this already; say how many more it takes and what for"),
        )
    })
}
