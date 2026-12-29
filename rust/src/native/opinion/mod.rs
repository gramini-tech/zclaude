//! The opinions as mechanisms: what the log shows is judged by small functions, and a rule's text
//! is told when its subject comes up. Here is what they all read: the calls of a session with
//! their results, what each command was for, and how a fired rule is written down.

use std::collections::BTreeMap;
use std::path::{Component, Path};
use std::sync::{Mutex, PoisonError};

use serde_json::{Value, json};

pub use jobs::Job;

use super::command::{only_reads, parts};
use super::facts::FILE;
use super::files;
use super::tools::{Cx, Done};
use crate::model::env::Env;
use crate::session::block::{Block, say_all};
use crate::session::event::{Body, Call, Event, Part, RunEnd, Touched, Was, calls};
use crate::session::ids::CallId;
use crate::session::log::{LogError, Tail};
use crate::session::pile::Piles;
use crate::session::reading::live;

pub use super::clean::is_prose;

pub mod asked;
pub mod builtin;
pub mod checks;
pub mod claims;
pub mod clean;
pub mod gates;
mod jobs;
pub mod kept;
pub mod playbook;
pub mod prose;
pub mod rules;
pub mod signs;
pub mod tally;

/// A fired gate or check is a `Told` with this before its id. `cdeck rules` counts them, and
/// nothing else records that a rule fired.
pub const FIRED: &str = "rule.";

/// What a rule wants of the work after it has spoken.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wants {
    /// That what it names is changed.
    Change,
    /// That what it names is left alone, or not done again.
    Leave,
}

impl Wants {
    #[must_use]
    pub const fn word(self) -> &'static str {
        match self {
            Self::Change => "change",
            Self::Leave => "leave",
        }
    }

    #[must_use]
    pub fn of(word: &str) -> Self {
        match word {
            "leave" => Self::Leave,
            _ => Self::Change,
        }
    }
}

/// The record of a rule that fired. `said` is what the model is to read of it; empty when it
/// has the words already, in a call's result or a refusal.
#[must_use]
pub fn fired(id: &str, wants: Wants, at: &[String], said: &str) -> Body {
    Body::Told {
        key: format!("{FIRED}{id}"),
        value: json!({ "wants": wants.word(), "at": at }),
        text: said.to_owned(),
        quoted: None,
    }
}

/// As much of a command's beginning names it.
const START: usize = 16;

/// The session's events as they are judged: kept here as the log grows, since a long log is not
/// read again for every call.
#[derive(Debug, Default)]
pub struct Past {
    seen: Mutex<Seen>,
    /// The opinions are switched off, to see what they are worth.
    is_off: bool,
}

#[derive(Debug, Default)]
struct Seen {
    tail: Option<Tail>,
    events: Vec<Event>,
}

/// `off` leaves the person's hooks and texts, and none of cdeck's own gates and checks.
const SWITCH: &str = "CDECK_OPINIONS";

impl Past {
    #[must_use]
    pub fn new(env: &Env) -> Self {
        Self {
            seen: Mutex::default(),
            is_off: env.get(SWITCH) == Some("off"),
        }
    }

    /// One that judges nothing: for what is done beside the session, and is not its own work.
    #[must_use]
    pub fn silent() -> Self {
        Self {
            seen: Mutex::default(),
            is_off: true,
        }
    }

    #[must_use]
    pub const fn is_off(&self) -> bool {
        self.is_off
    }

    /// Judge by what the session did; `None` where opinions are off or the log cannot be read.
    pub fn judge<T>(&self, cx: &Cx, look: impl FnOnce(&Work<'_>) -> T) -> Option<T> {
        if self.is_off {
            return None;
        }
        self.with(cx, look)
            .inspect_err(|error| tracing::warn!(%error, "the session's work is not judged"))
            .ok()
    }

    /// Look at what the session did up to now.
    pub fn with<T>(&self, cx: &Cx, look: impl FnOnce(&Work<'_>) -> T) -> Result<T, LogError> {
        let mut seen = self.seen.lock().unwrap_or_else(PoisonError::into_inner);
        let Seen { tail, events } = &mut *seen;
        let tail = match tail {
            Some(tail) => tail,
            None => tail.insert(Tail::of(cx.journal.home(), &cx.journal.opened().id, 0)?),
        };
        while let Some(mut event) = tail.event()? {
            match &mut event.body {
                Body::Seen { .. } | Body::Set { .. } => continue,
                Body::Replied { parts, .. } => {
                    parts.retain(|p| {
                        !matches!(p, Part::Thinking { .. } | Part::RedactedThinking { .. })
                    });
                }
                _ => {}
            }
            events.push(event);
        }
        Ok(look(&Work::new(events, &cx.piles, &cx.cwd)))
    }
}

/// What a session has done, for those who judge it.
pub struct Work<'a> {
    /// The events that still count.
    pub events: Vec<&'a Event>,
    pub piles: &'a Piles,
    /// The session's folder: paths in the log start from it.
    pub cwd: &'a Path,
    steps: Vec<Step<'a>>,
}

/// A call that has its result.
#[derive(Debug, Clone, Copy)]
pub struct Step<'a> {
    /// Of the result.
    pub seq: u64,
    pub id: &'a CallId,
    pub name: &'a str,
    pub input: &'a Value,
    pub how: &'a RunEnd,
    pub shown: &'a [Block],
    pub touched: &'a [Touched],
}

impl<'a> Step<'a> {
    /// A call that has just run and has no result in the log yet.
    #[must_use]
    pub fn now(work: &Work<'_>, call: &'a Call, done: &'a Done) -> Self {
        Self {
            seq: work.events.last().map_or(1, |e| e.seq + 1),
            id: &call.id,
            name: &call.name,
            input: &call.input,
            how: &done.how,
            shown: &done.shown,
            touched: &done.touched,
        }
    }

    /// The command it ran.
    #[must_use]
    pub fn command(&self) -> Option<&'a str> {
        command_of(self.name, self.input)
    }

    /// The command as records name it, with single spaces.
    #[must_use]
    pub fn key(&self) -> Option<String> {
        self.command().map(squeezed)
    }

    /// Whether its command ended with 0. A search that finds nothing does not fail as a call, and
    /// what it was to show it did not.
    #[must_use]
    pub fn has_passed(&self) -> bool {
        let exit = self.shown.iter().rev().find_map(|block| match block {
            Block::Output { exit, .. } => *exit,
            _ => None,
        });
        *self.how == RunEnd::Ok && exit.is_none_or(|exit| exit == 0)
    }

    /// What its command is for.
    #[must_use]
    pub fn shows(&self) -> Option<Shows> {
        self.command().map(shows_line)
    }

    /// What it showed, in words.
    #[must_use]
    pub fn said(&self) -> String {
        say_all(self.shown)
    }
}

impl<'a> Work<'a> {
    #[must_use]
    pub fn new(events: &'a [Event], piles: &'a Piles, cwd: &'a Path) -> Self {
        let events = live(events);
        let steps = steps(&events);
        Self {
            events,
            piles,
            cwd,
            steps,
        }
    }

    /// The finished calls, in the order of their results.
    #[must_use]
    pub fn steps(&self) -> &[Step<'a>] {
        &self.steps
    }

    /// The files that commands changed after they were read, each with the event that says so.
    pub fn rewritten(&self) -> impl Iterator<Item = (u64, &'a str)> {
        self.events.iter().filter_map(|event| match &event.body {
            Body::Told { key, value, .. } if key == FILE => Some((event.seq, value.as_str()?)),
            _ => None,
        })
    }

    /// Where the call is that `name` names: by its id, by the number of its output (`#12`), or by
    /// its command or how that begins (the last that ran so).
    #[must_use]
    pub fn find(&self, name: &str) -> Option<usize> {
        if let Some(number) = name.strip_prefix('#') {
            let has =
                |b: &Block| matches!(b, Block::Output { pile, .. } if pile.as_str() == number);
            return self.steps.iter().rposition(|s| s.shown.iter().any(has));
        }
        let key = squeezed(name);
        let by_id = self.steps.iter().position(|s| s.id.as_str() == name);
        by_id.or_else(|| last_run(&self.steps, &key))
    }

    /// After which event the turn began that is not over.
    #[must_use]
    pub fn turn_since(&self) -> u64 {
        let mut back = self.events.iter().rev();
        let ended = back.find(|e| matches!(e.body, Body::Ended { .. }));
        ended.map_or(0, |e| e.seq)
    }

    /// The finished calls of that turn.
    pub fn now(&self) -> impl Iterator<Item = &Step<'a>> {
        let since = self.turn_since();
        self.steps.iter().filter(move |s| s.seq > since)
    }

    /// The text of a file as it was; `None` when its bytes were not kept.
    #[must_use]
    pub fn text(&self, was: &Was) -> Option<String> {
        match was {
            Was::Absent => Some(String::new()),
            Was::Kept(pile) => self.piles.text(pile).ok(),
            Was::Lost => None,
        }
    }

    /// What a call did to each file: the lines taken out and those put in.
    #[must_use]
    pub fn changes(&self, step: &Step<'_>) -> Vec<Change> {
        step.touched
            .iter()
            .filter_map(|touched| {
                let before = self.text(&touched.before)?;
                let after = self.text(&touched.after)?;
                let mut change = Change {
                    path: touched.path.clone(),
                    ..Change::default()
                };
                for (line, text, sign) in lines_changed(&before, &after) {
                    if sign == '+' {
                        change.added.push((line, text));
                    } else {
                        change.removed.push((line, text));
                    }
                }
                Some(change)
            })
            .collect()
    }
}

/// The last step whose command is `key`, else the last whose command begins so, else the last with a
/// part that does: what comes after a `cd` is a command by itself.
fn last_run(steps: &[Step<'_>], key: &str) -> Option<usize> {
    let last = |fits: &dyn Fn(&str) -> bool| {
        let mut steps = steps.iter();
        steps.rposition(|s| s.key().is_some_and(|ran| fits(&ran)))
    };
    let start = key.trim_end_matches(['.', '…']).trim_end();
    let begins = |ran: &str| start.len() >= START && ran.starts_with(start);
    let has_part = |ran: &str| parts(ran).iter().any(|part| begins(&squeezed(part)));
    last(&|ran| ran == key)
        .or_else(|| last(&begins))
        .or_else(|| last(&has_part))
}

/// With which event the window began that the model has before it.
#[must_use]
pub fn window_since(events: &[&Event]) -> u64 {
    let mut back = events.iter().rev();
    let began = back.find(|e| matches!(e.body, Body::Window { .. }));
    began.map_or(0, |e| e.seq)
}

/// The calls among `events` that have their result.
#[must_use]
pub fn steps<'a>(events: &[&'a Event]) -> Vec<Step<'a>> {
    let mut asked = BTreeMap::new();
    let mut steps = Vec::new();
    for event in events {
        match &event.body {
            Body::Replied { parts, .. } => asked.extend(calls(parts).map(|c| (&c.id, c))),
            Body::Ran {
                call,
                how,
                shown,
                touched,
                ..
            } => {
                if let Some(of) = asked.get(call) {
                    steps.push(Step {
                        seq: event.seq,
                        id: &of.id,
                        name: &of.name,
                        input: &of.input,
                        how,
                        shown,
                        touched,
                    });
                }
            }
            _ => {}
        }
    }
    steps
}

/// What a call did to one file.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Change {
    pub path: String,
    /// With the line's number in the file as it is after.
    pub added: Vec<(usize, String)>,
    pub removed: Vec<(usize, String)>,
}

/// The lines that differ between two texts, each with its number in the new one and `+` or `-`.
#[must_use]
pub fn lines_changed(before: &str, after: &str) -> Vec<(usize, String, char)> {
    files::differs(before, after)
        .into_iter()
        .map(|c| {
            let sign = if c.is_new { '+' } else { '-' };
            (c.line, c.text.trim_end().to_owned(), sign)
        })
        .collect()
}

#[must_use]
pub fn squeezed(command: &str) -> String {
    command.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The command a call ran: `shell`'s, or the check after an edit.
#[must_use]
pub fn command_of<'a>(name: &str, input: &'a Value) -> Option<&'a str> {
    let key = match name {
        "shell" => "run",
        "edit" => "then",
        _ => return None,
    };
    let command = input.get(key)?.as_str()?;
    (!command.trim().is_empty()).then_some(command)
}

/// The files an edit names.
#[must_use]
pub fn edited(input: &Value) -> Vec<String> {
    let changes = match input.get("changes") {
        Some(Value::Array(all)) => all.iter().collect(),
        Some(one @ Value::Object(_)) => vec![one],
        _ => vec![input],
    };
    changes
        .into_iter()
        .flat_map(|c| [c.get("path"), c.get("move_to")])
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect()
}

/// What a command is for. The order is that of how far its success reaches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Shows {
    Read,
    Build,
    Lint,
    Test,
    Run,
    Release,
}

/// Words before a program that only say how it runs.
const WRAPPERS: [&str; 8] = [
    "time", "nice", "env", "nohup", "npx", "bunx", "exec", "sudo",
];

/// The program of one command and its arguments, past assignments and wrappers.
#[must_use]
pub fn words(part: &str) -> Vec<String> {
    let mut all = part
        .split_whitespace()
        .map(|w| w.replace(['"', '\''], ""))
        .peekable();
    loop {
        let Some(first) = all.peek() else {
            return vec![];
        };
        let is_assignment = first.split_once('=').is_some_and(|(name, _)| {
            !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        });
        if is_assignment || WRAPPERS.contains(&first.as_str()) {
            all.next();
        } else if first == "timeout" {
            all.next();
            all.next();
        } else if matches!(first.as_str(), "uv" | "poetry" | "bundle") {
            all.next();
            all.next_if(|w| w == "run" || w == "exec");
        } else {
            break;
        }
    }
    let mut all: Vec<String> = all.collect();
    if let Some(program) = all.first_mut()
        && let Some(name) = program.rsplit('/').next()
        && !name.is_empty()
    {
        *program = name.to_owned();
    }
    all
}

fn by_name(name: &str) -> Shows {
    let is =
        |w: &str| name == w || name.ends_with(&format!(":{w}")) || name.ends_with(&format!("-{w}"));
    if name.starts_with("test") || name.ends_with("test") || name.ends_with("tests") || is("check")
    {
        Shows::Test
    } else if name.starts_with("lint") || name.starts_with("typecheck") {
        Shows::Lint
    } else if name.starts_with("build") {
        Shows::Build
    } else {
        Shows::Run
    }
}

/// What one command of a line is for.
#[must_use]
pub fn shows(part: &str) -> Shows {
    let words = words(part);
    let mut words = words.iter().map(String::as_str);
    let Some(program) = words.next() else {
        return Shows::Read;
    };
    let rest: Vec<&str> = words.collect();
    let has = |w: &str| rest.contains(&w);
    let sub = rest
        .iter()
        .copied()
        .find(|a| !a.starts_with(['-', '+']))
        .unwrap_or_default();
    // It says what it is, and checks nothing.
    let mut said = rest.iter().filter(|a| !a.contains('>'));
    if let (Some(only), None) = (said.next(), said.next())
        && ["--version", "-V", "--help", "-h"].contains(only)
    {
        return Shows::Read;
    }
    let stem = program.rsplit_once('.').map_or(program, |(stem, _)| stem);
    let script = by_name(stem);
    match program {
        "git" if sub == "push" => Shows::Release,
        "gh" if sub == "release" && has("create") => Shows::Release,
        "kubectl" | "terraform" if sub == "apply" => Shows::Release,
        "npm" | "pnpm" | "yarn" | "bun" | "cargo" | "wrangler" | "fly" | "firebase"
            if sub == "publish" || sub == "deploy" =>
        {
            Shows::Release
        }
        "cargo" => match sub {
            "test" | "nextest" => Shows::Test,
            "clippy" => Shows::Lint,
            "fmt" if has("--check") => Shows::Lint,
            "build" | "check" => Shows::Build,
            _ => Shows::Run,
        },
        "pytest" | "jest" | "vitest" | "mocha" | "rspec" | "ctest" | "phpunit" => Shows::Test,
        "python" | "python3" if has("-m") && (sub == "pytest" || sub == "unittest") => Shows::Test,
        "node" if has("--test") => Shows::Test,
        "deno" if sub == "test" => Shows::Test,
        "go" => match sub {
            "test" => Shows::Test,
            "vet" => Shows::Lint,
            "build" => Shows::Build,
            _ => Shows::Run,
        },
        "tsc" if has("--noEmit") => Shows::Lint,
        "ruff" | "eslint" | "mypy" | "pyright" | "basedpyright" | "flake8" | "shellcheck"
        | "golangci-lint" => Shows::Lint,
        "rustfmt" | "prettier" if has("--check") => Shows::Lint,
        "make" if sub.is_empty() => Shows::Build,
        "make" | "just" => by_name(sub),
        "npm" | "pnpm" | "yarn" | "bun" => match sub {
            "test" | "t" => Shows::Test,
            "run" => rest
                .iter()
                .position(|a| *a == "run")
                .and_then(|at| rest.get(at + 1))
                .map_or(Shows::Run, |name| by_name(name)),
            "build" => Shows::Build,
            _ => Shows::Run,
        },
        "mvn" | "gradle" | "gradlew" if has("test") => Shows::Test,
        "tsc" | "ninja" | "rustc" | "gcc" | "clang" | "javac" | "mvn" | "gradle" | "gradlew" => {
            Shows::Build
        }
        "curl"
            if !rest
                .iter()
                .any(|a| ["-X", "-d", "-F", "-T"].contains(a) || a.starts_with("--data")) =>
        {
            Shows::Read
        }
        _ if only_reads(part) => Shows::Read,
        // A script says what it is by its name.
        name if Path::new(name)
            .extension()
            .is_some_and(|e| e == "sh" || e == "py") =>
        {
            script
        }
        _ => Shows::Run,
    }
}

/// The furthest that any command of a line reaches.
#[must_use]
pub fn shows_line(command: &str) -> Shows {
    let all = parts(command);
    all.iter().map(|p| shows(p)).max().unwrap_or(Shows::Read)
}

/// Whether a line builds or checks something: a failure of it is a fault of the work, where that of
/// a program that only ran may be an answer.
#[must_use]
pub fn is_check(command: &str) -> bool {
    let checks = Shows::Build..=Shows::Test;
    parts(command).iter().any(|p| checks.contains(&shows(p)))
}

/// Folders that a program fills by running.
const CACHES: [&str; 4] = ["__pycache__", ".mypy_cache", ".pytest_cache", ".ruff_cache"];

fn is_below(path: &str, folders: &[&str]) -> bool {
    let is_one = |part: Component<'_>| {
        folders
            .iter()
            .any(|name| part == Component::Normal(name.as_ref()))
    };
    Path::new(path).components().any(is_one)
}

/// Whether a run has left it behind, which nobody wrote.
#[must_use]
pub fn is_cache(path: &str) -> bool {
    is_below(path, &CACHES)
}

/// Whether it is no work: a draft, a log, or a cache.
#[must_use]
pub fn is_scratch(path: &str) -> bool {
    is_below(path, &["tmp"]) || is_cache(path)
}

#[cfg(test)]
pub(crate) mod testkit;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_is_known_by_what_it_is_for() {
        for (line, expected) in [
            ("ls -la && git status", Shows::Read),
            ("uv run ruff --version 2>&1 | tail -1", Shows::Read),
            ("basedpyright", Shows::Lint),
            ("curl -s http://localhost/x", Shows::Read),
            ("curl -X POST http://localhost/x", Shows::Run),
            ("cargo build", Shows::Build),
            ("FOO=1 timeout 60 cargo clippy -- -D warnings", Shows::Lint),
            ("cd a && go test ./...", Shows::Test),
            ("npm run test:unit", Shows::Test),
            ("node --test test/a.test.js > log 2>&1", Shows::Test),
            ("node src/cli.js", Shows::Run),
            ("cargo build && ./target/debug/app", Shows::Run),
            ("git push origin main", Shows::Release),
            ("./run.sh", Shows::Run),
            ("scripts/test.sh", Shows::Test),
            ("", Shows::Read),
        ] {
            assert_eq!(shows_line(line), expected, "{line}");
        }
    }
}
