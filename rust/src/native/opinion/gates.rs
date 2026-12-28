//! What is held before it happens: by what the log and the tree show, and with the rule's number.

use std::path::{Component, Path};

use serde_json::{Value, json};

use super::{Wants, Work, clean, fired, is_check, is_scratch, squeezed, words};
use crate::native::boot::{Places, project};
use crate::native::command::parts;
use crate::native::gate::act::{Act, Kind};
use crate::native::gate::word::PLANS;
use crate::session::ask::{Ask, Choice, Field, FieldKind, Stops, Want};
use crate::session::event::{Body, Was};
use crate::session::ids::SessionId;

mod ask;
pub mod bans;
mod builds;
mod children;
mod confidential;
mod disk;
mod flags;
mod git;
mod handed;
mod heredoc;
mod line;
mod outside;
mod signals;
mod space;
mod suite;

use ask::{ask_git, is_true, settings};

/// A file larger than this is not searched for a name.
const FILE_MAX: u64 = 1024 * 1024;
/// As many files are searched, and as many places are shown.
const FILES_MAX: usize = 20_000;
const SHOWN: usize = 5;
/// Code that nothing may delete unasked.
const MARK: &str = "critical: do-not-delete";

/// An act that a rule holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Held {
    pub rule: &'static str,
    pub why: String,
    /// The person can allow it, this once.
    pub may_ask: bool,
}

impl Held {
    const fn ask(rule: &'static str, why: String) -> Self {
        Self {
            rule,
            why,
            may_ask: true,
        }
    }

    const fn no(rule: &'static str, why: String) -> Self {
        Self {
            rule,
            why,
            may_ask: false,
        }
    }

    /// The record for the log, which `cdeck rules` counts.
    #[must_use]
    pub fn body(&self, act: &Act, cwd: &Path) -> Body {
        let at = match &act.kind {
            Kind::Run { command, .. } => squeezed(command),
            Kind::Write(path) => {
                crate::model::spelling::worded(path.strip_prefix(cwd).unwrap_or(path))
            }
            Kind::Read(_) | Kind::Reach(_) | Kind::Other => String::new(),
        };
        fired(self.rule, Wants::Leave, &[at], "")
    }
}

/// The gate that holds an act, if one does.
#[must_use]
pub fn gate(work: &Work<'_>, root: &Path, act: &Act) -> Option<Held> {
    match &act.kind {
        Kind::Write(path) => {
            if let Some(held) = children::of_a_child(work, |brief| {
                children::kept_out(brief, root, path, work.cwd)
            }) {
                return Some(held);
            }
            let goes = act.input.get("command").and_then(Value::as_str);
            let goes = goes.is_some_and(|command| !removed(command).is_empty());
            bans::is_lifted_by(path, &act.input)
                .or_else(|| frozen(root, path))
                .or_else(|| children::is_a_childs(work, path))
                .or_else(|| under_check(work, path))
                .or_else(|| goes.then(|| deletion(work, root, path)).flatten())
        }
        Kind::Run { command, .. } => of_a_command(work, root, act, command),
        Kind::Reach(_) if act.tool == "Agent" => children::are_many(work),
        Kind::Reach(_) | Kind::Other => confidential::called(root, act),
        Kind::Read(_) => None,
    }
}

/// What holds whatever is set, also where the opinions are switched off: work that would be lost, a
/// guard that would be lifted, a store that would go, and what is not to leave this machine.
#[must_use]
pub fn never(work: &Work<'_>, root: &Path, act: &Act) -> Option<Held> {
    match &act.kind {
        Kind::Write(path) => bans::is_lifted_by(path, &act.input).or_else(|| frozen(root, path)),
        Kind::Run { command, .. } => {
            never_by_a_command(work, root, command, &line::read(work.cwd, command))
        }
        Kind::Reach(_) | Kind::Other => confidential::called(root, act),
        Kind::Read(_) => None,
    }
}

fn never_by_a_command(
    work: &Work<'_>,
    root: &Path,
    command: &str,
    runs: &[line::Run],
) -> Option<Held> {
    git::held(work, root, runs)
        .or_else(|| bans::held(root, command, runs))
        .or_else(|| confidential::ran(root, runs))
        .or_else(|| space::held(root, runs))
        .or_else(|| outside::drops_a_store(command))
        .or_else(|| outside::takes_a_login(command))
}

fn of_a_command(work: &Work<'_>, root: &Path, act: &Act, command: &str) -> Option<Held> {
    let runs = line::read(work.cwd, command);
    let deletes = || {
        let mut gone = removed(command).into_iter();
        gone.find_map(|file| deletion(work, root, &work.cwd.join(file)))
    };
    let of_a_child = children::of_a_child(work, |_| {
        children::git_is_the_parents(root, work.cwd, command)
    });
    of_a_child
        .or_else(|| never_by_a_command(work, root, command, &runs))
        .or_else(|| signals::signals(work, command))
        .or_else(|| outside::is_for_another_machine(root, command))
        .or_else(|| suite::held(work, root, act, command))
        .or_else(deletes)
        .or_else(|| {
            let (rule, why) = clean::at_commit(work, command)?;
            Some(Held::no(rule, why))
        })
}

/// 03.9: a migration that is in the upstream branch is frozen.
fn frozen(root: &Path, path: &Path) -> Option<Held> {
    let is_migration = path.components().any(|c| {
        matches!(c, Component::Normal(n)
            if n.eq_ignore_ascii_case("migrations") || n.eq_ignore_ascii_case("migration"))
    });
    if !is_migration {
        return None;
    }
    let shown = crate::model::spelling::worded(path.strip_prefix(root).ok()?);
    let pushed = format!("@{{u}}:./{shown}");
    let is_pushed = ask_git(root, &["cat-file", "-e", &pushed]).is_some();
    is_pushed.then(|| {
        Held::no(
            "03.9",
            format!(
                "{shown} is a migration that is pushed, so it is frozen: write a new numbered migration instead"
            ),
        )
    })
}

/// 01.20: what a running build or check reads is not edited under it. A server that runs in the
/// background is meant to see the change.
fn under_check(work: &Work<'_>, path: &Path) -> Option<Held> {
    let shown = crate::model::spelling::worded(path.strip_prefix(work.cwd).unwrap_or(path));
    if is_scratch(&shown) {
        return None;
    }
    let command = work
        .steps()
        .iter()
        .filter_map(|s| work.still_runs(s))
        .find(|c| is_check(c))?;
    Some(Held::no(
        "01.20",
        format!(
            "`{command}` still runs and may read {shown}: wait for it (`shell` with `job` and `wait`), or stop it first"
        ),
    ))
}

/// What a tool writes for itself and writes again when it is gone, whoever names it.
const REBUILT: [&str; 5] = [
    ".tsbuildinfo",
    ".eslintcache",
    ".stylelintcache",
    ".pyc",
    ".log",
];

/// 02.4: a file that is marked critical, or that others use, is not deleted without the person.
fn deletion(work: &Work<'_>, root: &Path, path: &Path) -> Option<Held> {
    let inside = crate::model::spelling::worded(path.strip_prefix(root).ok()?);
    if is_scratch(&inside) {
        return None;
    }
    if Path::new(&inside).starts_with(PLANS) && path.exists() {
        return Some(Held::ask(
            "02.4",
            format!(
                "{inside} belongs to the project's plans, the record of what people asked for and decided: one that no longer holds is marked superseded and stays"
            ),
        ));
    }
    if is_own(work, path) {
        return None;
    }
    marked(root, path).or_else(|| in_use(root, path, &inside))
}

/// A file there that says of itself that it is not to be deleted.
fn marked(root: &Path, path: &Path) -> Option<Held> {
    let marked = files_in(path).find(|e| {
        let text = std::fs::read_to_string(e.path());
        text.is_ok_and(|text| text.to_lowercase().contains(MARK))
    })?;
    let marked = marked.path().strip_prefix(root).unwrap_or(path);
    let name = crate::model::spelling::worded(marked);
    Some(Held::ask("02.4", format!("{name} is marked {MARK}")))
}

/// A file that others name.
fn in_use(root: &Path, path: &Path, inside: &str) -> Option<Held> {
    let is_kept = path.is_file() && !REBUILT.iter().any(|end| inside.ends_with(end));
    let found = is_kept.then(|| references(root, inside, &[]));
    let found = found.filter(|found| found.count > 0)?;
    let (at, named) = (places(found.count), found.first.join(", "));
    Some(Held::ask(
        "02.4",
        format!(
            "{inside} would be deleted and is used in {at} ({named}): say what it does and what takes its place"
        ),
    ))
}

/// The files that git would see there and that are no larger than what is searched.
fn files_in(at: &Path) -> impl Iterator<Item = ignore::DirEntry> {
    let all = ignore::WalkBuilder::new(at).build().flatten();
    all.take(FILES_MAX).filter(|e| {
        e.metadata()
            .is_ok_and(|m| m.is_file() && m.len() <= FILE_MAX)
    })
}

/// Whether this session made the file.
fn is_own(work: &Work<'_>, path: &Path) -> bool {
    let touched = work.steps().iter().flat_map(|s| s.touched);
    let mut of_it = touched.filter(|t| work.cwd.join(&t.path) == path);
    of_it.any(|t| t.before == Was::Absent)
}

#[must_use]
pub fn places(count: usize) -> String {
    if count == 1 {
        "1 place".to_owned()
    } else {
        format!("{count} places")
    }
}

/// Where a file is used.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Uses {
    pub count: usize,
    pub first: Vec<String>,
}

/// How a line of code names the file that it uses.
const TAKES: [&str; 9] = [
    "import", "require", "include", "use ", "mod ", "from ", "source ", "load", "export",
];
/// Names that say nothing of a file by themselves.
const GENERIC: [&str; 9] = [
    "main", "index", "mod", "lib", "test", "tests", "types", "utils", "__init__",
];

/// The lines of the project's files that name the file at `path`: with its ending, or as what
/// they take in. `skip` are files that are not looked at.
#[must_use]
pub fn references(root: &Path, path: &str, skip: &[&str]) -> Uses {
    let mut uses = Uses::default();
    let path = Path::new(path);
    let (Some(name), Some(stem)) = (path.file_name(), path.file_stem()) else {
        return uses;
    };
    let (name, stem) = (name.to_string_lossy(), stem.to_string_lossy());
    if stem.len() < 3 || GENERIC.contains(&&*stem) {
        return uses;
    }
    for file in files_in(root) {
        let inside = file.path().strip_prefix(root).unwrap_or(path);
        if inside == path || skip.iter().any(|s| Path::new(s) == inside) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(file.path()) else {
            continue;
        };
        if !text.contains(&*stem) {
            continue;
        }
        for (n, line) in text.lines().enumerate() {
            let takes = || TAKES.iter().any(|t| line.contains(t)) && has_word(line, &stem);
            if has_word(line, &name) || takes() {
                uses.count += 1;
                if uses.first.len() < SHOWN {
                    uses.first.push(format!(
                        "{}:{}",
                        crate::model::spelling::worded(inside),
                        n + 1
                    ));
                }
            }
        }
    }
    uses
}

#[must_use]
pub fn has_word(line: &str, word: &str) -> bool {
    let edge = |c: char| c.is_alphanumeric() || c == '_';
    line.match_indices(word).any(|(at, found)| {
        let before = line.get(..at).and_then(|t| t.chars().next_back());
        let after = line.get(at + found.len()..).and_then(|t| t.chars().next());
        before.is_none_or(|c| !edge(c)) && after.is_none_or(|c| !edge(c))
    })
}

/// The files a command removes, as it names them.
fn removed(command: &str) -> Vec<String> {
    let of = |part: &String| {
        let all = words(part);
        let is = |n: usize, word: &str| all.get(n).is_some_and(|w| w == word);
        let skip = match () {
            () if is(0, "rm") => 1,
            () if is(0, "git") && is(1, "rm") => 2,
            () => return vec![],
        };
        let files = all.into_iter().skip(skip);
        files.filter(|a| !a.starts_with('-')).collect()
    };
    parts(command).iter().flat_map(of).collect()
}

/// The ask whether a project is production has the same number in every session (00.7).
pub const PRODUCTION: &str = "production";

/// Whether the project is production, as its settings have it; `None` when that was never asked.
#[must_use]
pub fn production(at: &Places) -> Option<bool> {
    project::find(at, PRODUCTION).map(|value| value == "true")
}

/// The question, asked when a session is about to change a project for the first time. It goes on
/// as if it were none, and the person changes that when it is wrong.
#[must_use]
pub fn is_it_production(from: &SessionId) -> Ask {
    let choice = |value: &str, help: &str| Choice {
        value: value.to_owned(),
        label: value.to_owned(),
        help: help.to_owned(),
        preview: String::new(),
    };
    Ask {
        id: PRODUCTION.into(),
        from: from.clone(),
        about: None,
        title: "Is this project production?".to_owned(),
        why: vec![],
        want: Want::Form {
            fields: vec![Field {
                key: PRODUCTION.to_owned(),
                label: "Is this project production?".to_owned(),
                is: FieldKind::Choice {
                    options: vec![
                        choice(
                            "no",
                            "a bad shape may be rewritten with everything that uses it; a name that others outside can import stays, or your reply says that it goes",
                        ),
                        choice(
                            "yes",
                            "a change here could break live data, users or a contract",
                        ),
                    ],
                    many: false,
                    free: false,
                },
                required: true,
                now: None,
                help: String::new(),
            }],
        },
        recommended: Some(json!({ PRODUCTION: "no" })),
        undoable: true,
        stops: Stops::Nothing,
        until_ms: None,
    }
}

/// Keep the person's answer in the project's settings.
pub fn keep_production(at: &Places, answer: &Value) -> std::io::Result<()> {
    let is = answer.get(PRODUCTION).and_then(Value::as_str) == Some("yes");
    project::set(&at.own(), PRODUCTION, &is.to_string())
}

/// Nobody has said: go on as if it were none, and do not ask again in the next session.
pub fn assume_no_production(at: &Places) -> std::io::Result<()> {
    project::set(&at.kept(), PRODUCTION, "false # assumed, nobody has said")
}

#[cfg(test)]
mod tests;
