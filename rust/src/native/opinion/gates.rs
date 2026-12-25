//! What is held before it happens: by what the log and the tree show, and with the rule's number.

use std::path::{Component, Path};
use std::time::Duration;

use serde_json::{Value, json};

use super::{Wants, Work, fired, is_check, is_scratch, squeezed, words};
use crate::native::boot::{Places, project};
use crate::native::command::parts;
use crate::native::gate::act::{Act, Kind, real};
use crate::native::team::Brief;
use crate::native::tools::resolve;
use crate::session::ask::{Ask, Choice, Field, FieldKind, Stops, Want};
use crate::session::event::{Author, Body, Event, RunEnd, Was};
use crate::session::ids::SessionId;

mod outside;

/// How long a question to git may take.
const GIT_LIMIT: Duration = Duration::from_secs(2);
/// A file larger than this is not searched for a name.
const FILE_MAX: u64 = 1024 * 1024;
/// As many files are searched, and as many places are shown.
const FILES_MAX: usize = 20_000;
const SHOWN: usize = 5;
/// So many children need no word of the person's.
const CHILDREN: usize = 10;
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
            if let Some(held) = of_a_child(work, |brief| kept_out(brief, root, path, work.cwd)) {
                return Some(held);
            }
            let goes = act.input.get("command").and_then(Value::as_str);
            let goes = goes.is_some_and(|command| !removed(command).is_empty());
            frozen(root, path)
                .or_else(|| under_check(work, path))
                .or_else(|| goes.then(|| deletion(work, root, path)).flatten())
        }
        Kind::Run { command, .. } => {
            of_a_child(work, |_| git_is_the_parents(root, work.cwd, command))
                .or_else(|| signals(work, command))
                .or_else(|| outside::drops_a_store(command))
                .or_else(|| outside::takes_a_login(command))
                .or_else(|| outside::is_for_another_machine(root, command))
                .or_else(|| {
                    let mut gone = removed(command).into_iter();
                    gone.find_map(|file| deletion(work, root, &work.cwd.join(file)))
                })
        }
        Kind::Reach(_) if act.tool == "Agent" => many_children(work),
        Kind::Read(_) | Kind::Reach(_) | Kind::Other => None,
    }
}

/// What holds only a session that another one has started.
fn of_a_child(work: &Work<'_>, held: impl FnOnce(&Brief) -> Option<Held>) -> Option<Held> {
    let opened = work.events.first().map(|event| &event.body);
    if !matches!(opened, Some(Body::Opened(opened)) if opened.parent.is_some()) {
        return None;
    }
    held(&Brief::of(work.events.iter().copied())?)
}

/// 06.6: a child changes what its brief names.
fn kept_out(brief: &Brief, root: &Path, path: &Path, cwd: &Path) -> Option<Held> {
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
fn git_is_the_parents(root: &Path, cwd: &Path, command: &str) -> Option<Held> {
    let mut at = cwd.to_owned();
    for part in parts(command) {
        let all = words(&part);
        let mut all = all.iter().map(String::as_str);
        match all.next() {
            Some("cd") => {
                at = all.next().map_or_else(|| at.clone(), |to| resolve(&at, to));
                continue;
            }
            Some("git") => {}
            _ => continue,
        }
        let mut here = at.clone();
        let mut verb = None;
        while let Some(word) = all.next() {
            match word {
                "-C" => here = all.next().map_or(here, |to| resolve(&at, to)),
                "-c" => {
                    all.next();
                }
                _ if word.starts_with('-') => {}
                _ => {
                    verb = Some(word);
                    break;
                }
            }
        }
        let rest: Vec<&str> = all.collect();
        let first = rest.first().copied();
        let only_shows = match verb {
            Some("stash") => matches!(first, Some("list" | "show")),
            Some("worktree") => first == Some("list"),
            Some("tag") => first.is_none_or(|word| matches!(word, "-l" | "--list" | "-n")),
            _ => false,
        };
        if verb.is_some_and(|verb| GIT_WRITES.contains(&verb))
            && !only_shows
            && real(&here).starts_with(real(root))
        {
            return Some(Held::no("05.4", GIT.to_owned()));
        }
    }
    None
}

/// 06.3: more than ten children for one thing the person asked for need their word.
fn many_children(work: &Work<'_>) -> Option<Held> {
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
    let git = |args: &[&str]| {
        let mut command = std::process::Command::new("git");
        let command = command
            .args(["--no-optional-locks", "-C"])
            .arg(root)
            .args(args);
        crate::model::proc::output(command, GIT_LIMIT).is_ok_and(|out| out.is_some())
    };
    let is_pushed = git(&["cat-file", "-e", &format!("@{{u}}:./{shown}")]);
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

/// 02.4: a file that is marked critical, or that others use, is not deleted without the person.
fn deletion(work: &Work<'_>, root: &Path, path: &Path) -> Option<Held> {
    let inside = crate::model::spelling::worded(path.strip_prefix(root).ok()?);
    if is_scratch(&inside) || is_own(work, path) {
        return None;
    }
    let marked = files_in(path).find(|e| {
        let text = std::fs::read_to_string(e.path());
        text.is_ok_and(|text| text.to_lowercase().contains(MARK))
    });
    if let Some(marked) = marked {
        let marked = marked.path().strip_prefix(root).unwrap_or(path);
        return Some(Held::ask(
            "02.4",
            format!(
                "{} is marked {MARK}",
                crate::model::spelling::worded(marked)
            ),
        ));
    }
    if !path.is_file() {
        return None;
    }
    let found = references(root, &inside, &[]);
    (found.count > 0).then(|| {
        Held::ask(
            "02.4",
            format!(
                "{inside} would be deleted and is used in {} ({}): say what it does and what takes its place",
                places(found.count),
                found.first.join(", ")
            ),
        )
    })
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

/// 06.10: only processes that this session started are signalled.
fn signals(work: &Work<'_>, command: &str) -> Option<Held> {
    let ask = |what: &str| {
        Held::ask(
            "06.10",
            format!(
                "{what} may stop a process that this session did not start; its own it stops by number (`shell` with `job` and `stop`)"
            ),
        )
    };
    for part in parts(command) {
        let all = words(&part);
        let mut all = all.iter().map(String::as_str);
        match all.next() {
            Some(program @ ("pkill" | "killall")) => return Some(ask(program)),
            Some("kill") => {}
            _ => continue,
        }
        let started = started(work);
        while let Some(target) = all.next() {
            if matches!(target, "-s" | "-n" | "--signal") {
                all.next();
            } else if !target.starts_with(['-', '$', '%', '`'])
                && !started.iter().any(|s| s == target)
            {
                return Some(ask(&format!("kill {target}")));
            }
        }
    }
    None
}

/// The process numbers that commands printed as they started something.
fn started(work: &Work<'_>) -> Vec<String> {
    let commands = work.steps().iter().filter(|s| {
        s.name == "shell"
            && s.command()
                .is_some_and(|c| c.contains("$!") || c.contains("$$"))
    });
    commands
        .flat_map(|s| {
            let said = s.said();
            let numbers = said.split(|c: char| !c.is_ascii_digit());
            let numbers = numbers.filter(|w| w.len() >= 2).map(str::to_owned);
            numbers.collect::<Vec<_>>()
        })
        .collect()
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
                            "bad shapes are rewritten, and what they replace is deleted",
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
