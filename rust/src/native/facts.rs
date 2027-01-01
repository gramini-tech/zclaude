//! What the model is told that is not in the frozen prefix: where it is, what day it is, and
//! whatever changes while it works. A fact is told when it is new or different from what the log
//! says was told last in this window, so a session that goes on is told nothing twice.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use serde_json::{Value, json};

use super::boot::EXCLUDES;
use super::boot::instructions::Instructions;
use super::boot::roles::{self, Role};
use super::boot::skills::{self, Skill, first_sentence};
use super::boot::taught::Taught;
use super::boot::{Boot, Places};
use super::gate::mark;
use super::gate::mode::Mode;
use super::gate::word::PLANS;
use super::guide::Guide;
use super::model::Served;
use super::opinion::gates;
use super::tools::{Cx, shown_path};
use crate::session::event::Body;
use crate::session::fleet::Around;
use crate::session::ids::PileId;
use crate::session::options::Limit;

mod channels;
mod fleet;
pub mod list;
mod role;
mod servers;
mod start;
mod used;

pub use channels::told as told_in_channels;
use fleet::Fleet;
use role::OwnRole;
use servers::Servers;
use used::{Room, Time};

/// A server's own words, and those of one instruction file that changed: at most this much.
const WORDS_MAX: usize = 4 * 1024;
/// What is said of all roles together.
const ROLES: usize = 1500;
/// How long `git status` may take for the one count that the first request has.
const COUNT_LIMIT: Duration = Duration::from_secs(1);
/// What facts are read from.
pub struct Here<'a> {
    pub boot: &'a Boot,
    pub cx: &'a Cx,
    /// How much the model is told of how to go about its work.
    pub guide: Guide,
    pub served: Option<&'a Served>,
    /// How much of the window is used, in percent.
    pub used: Option<u64>,
    /// How long the request may take.
    pub within: Option<Limit>,
    /// Whether the model itself ran something since facts were last read.
    pub ran: bool,
    /// The sources as they are now.
    pub now: Sources,
    /// The person's machines, where the daemon could be asked.
    pub machines: Option<Around>,
}

/// The sources that may change while a session is open.
#[derive(Debug, Clone, Default)]
pub struct Sources {
    pub instructions: Instructions,
    pub taught: Taught,
    pub skills: Vec<Skill>,
    pub roles: Vec<Role>,
}

impl Sources {
    #[must_use]
    pub fn read(boot: &Boot) -> Self {
        let plugins = super::plugins::on(&boot.places, &boot.settings);
        Self {
            instructions: if boot.is_uninstructed {
                Instructions::default()
            } else {
                Instructions::read(
                    &boot.places,
                    std::env::home_dir(),
                    &boot.settings.names(EXCLUDES),
                )
            },
            taught: if boot.settings.trusted {
                Taught::read(&boot.places.own())
            } else {
                Taught::default()
            },
            skills: skills::read(&boot.places, &plugins, &boot.settings),
            roles: roles::read(&boot.places, &plugins),
        }
    }
}

/// Something that is the case, and may become otherwise.
pub trait Fact: Sync {
    fn key(&self) -> &'static str;
    /// `None`: there is nothing of the kind.
    fn read(&self, here: &Here<'_>) -> Option<Value>;
    /// Empty when it needs no word.
    fn first(&self, now: &Value, here: &Here<'_>) -> String;
    fn changed(&self, was: &Value, now: &Value, here: &Here<'_>) -> String;
    fn gone(&self, _: &Value) -> String {
        String::new()
    }
}

static ALL: [&dyn Fact; 13] = [
    &OwnRole, &Place, &Fleet, &Date, &Git, &Model, &Leave, &Room, &Time, &Follow, &Skills, &Roles,
    &Servers,
];

/// The events that tell what is new against `told`, the last values of this window.
#[must_use]
pub fn news(told: &BTreeMap<String, Value>, here: &Here<'_>) -> Vec<Body> {
    let facts = ALL.iter().filter_map(|fact| differing(*fact, told, here));
    let mut news: Vec<Body> = facts.collect();
    news.extend(channels::told(told, here.machines.as_ref()));
    news.extend(list::told(told, here));
    news.extend(start::handed(here, told.contains_key(start::KEY)));
    nested(told, here, &mut news);
    news.extend(rewritten(here));
    news.append(&mut jobs(here.cx));
    news.extend(met(told, here));
    news
}

fn differing(fact: &dyn Fact, told: &BTreeMap<String, Value>, here: &Here<'_>) -> Option<Body> {
    let was = told
        .get(fact.key())
        .filter(|was| **was != Value::Bool(false));
    let now = fact.read(here);
    let text = match (was, &now) {
        (None, Some(now)) => fact.first(now, here),
        (Some(was), Some(now)) if was != now => fact.changed(was, now, here),
        (Some(was), None) => fact.gone(was),
        _ => return None,
    };
    // `false` stands for what is no longer there: nothing would not be remembered.
    let now = now.unwrap_or(Value::Bool(false));
    Some(tell(fact.key(), now, text, None))
}

/// The key of the fact that says that a file is another than when it was read. Its value names one
/// that a command of this session changed.
pub const FILE: &str = "file";

/// Files that were read and are now others.
fn rewritten(here: &Here<'_>) -> Vec<Body> {
    let files = here.cx.files.news().into_iter().map(|one| {
        let name = shown_path(&here.cx.cwd, &one.path);
        let who = if one.is_ours {
            "A command of yours"
        } else {
            "Somebody else"
        };
        let is_there = one.path.exists();
        let text = if is_there {
            format!("{who} has changed {name} since you read it.")
        } else {
            format!("{who} has removed {name}.")
        };
        // What this session's own commands changed counts as its work.
        let changed = if one.is_ours {
            json!(name)
        } else {
            Value::Null
        };
        tell(FILE, changed, text, one.lines.filter(|_| is_there))
    });
    files.collect()
}

/// What servers that were met for the first time say of themselves.
fn met(told: &BTreeMap<String, Value>, here: &Here<'_>) -> Vec<Body> {
    let met = here.cx.more.met().into_iter();
    let new = met.filter_map(|(name, words)| {
        let key = format!("server.{name}");
        let text = format!("What the MCP server {name} says about its tools:");
        (!told.contains_key(&key)).then(|| tell(&key, json!(true), text, Some(cut(&words))))
    });
    new.collect()
}

/// Instructions that belong to files that were just read.
fn nested(told: &BTreeMap<String, Value>, here: &Here<'_>, news: &mut Vec<Body>) {
    let mut now: Vec<String> = Vec::new();
    for file in here.cx.files.fresh() {
        for one in here.now.instructions.about(&file, &here.cx.cwd) {
            let key = format!("for.{}", one.path.display());
            if told.contains_key(&key) || now.contains(&key) {
                continue;
            }
            let text = format!(
                "Instructions for the files there, from {}:\n\n{}",
                one.path.display(),
                one.text
            );
            news.push(tell(&key, json!(true), text, None));
            now.push(key);
        }
    }
}

#[must_use]
pub fn tell(key: &str, value: Value, text: String, quoted: Option<String>) -> Body {
    Body::Told {
        key: key.to_owned(),
        value,
        text,
        quoted,
    }
}

fn cut(text: &str) -> String {
    let at = text.floor_char_boundary(WORDS_MAX);
    text.get(..at).unwrap_or_default().trim().to_owned()
}

fn words(value: &Value, key: &str) -> String {
    let text = value.get(key).and_then(Value::as_str);
    text.unwrap_or_default().to_owned()
}

/// The entries of a table that are new or different, and the names of those that are gone.
fn differs<'a>(was: &'a Value, now: &'a Value) -> (Vec<&'a str>, Vec<&'a str>) {
    let (Some(was), Some(now)) = (was.as_object(), now.as_object()) else {
        return (vec![], vec![]);
    };
    let changed = now
        .iter()
        .filter(|(key, value)| was.get(*key) != Some(value));
    let gone = was.keys().filter(|key| !now.contains_key(*key));
    (
        changed.map(|(key, _)| key.as_str()).collect(),
        gone.map(String::as_str).collect(),
    )
}

struct Place;

impl Fact for Place {
    fn key(&self) -> &'static str {
        "place"
    }

    fn read(&self, here: &Here<'_>) -> Option<Value> {
        let mut place = json!({
            "folder": here.cx.cwd,
            "root": here.boot.places.root,
            "system": format!("{} {}", std::env::consts::OS, std::env::consts::ARCH),
        });
        if gates::production(&here.boot.places) == Some(true)
            && let Some(place) = place.as_object_mut()
        {
            place.insert(gates::PRODUCTION.to_owned(), json!(true));
        }
        Some(place)
    }

    fn first(&self, now: &Value, _: &Here<'_>) -> String {
        let (folder, root) = (words(now, "folder"), words(now, "root"));
        let root = if root == folder {
            String::new()
        } else {
            format!(", in the project {root}")
        };
        let live = if now.get(gates::PRODUCTION).is_some() {
            " The project is production: a change that touches live data or behaviour ships with a way back, and the user signs it off."
        } else {
            ""
        };
        format!(
            "You work in {folder}{root}, on {}.{live}",
            words(now, "system")
        )
    }

    fn changed(&self, _: &Value, now: &Value, here: &Here<'_>) -> String {
        self.first(now, here)
    }
}

struct Date;

impl Fact for Date {
    fn key(&self) -> &'static str {
        "date"
    }

    fn read(&self, _: &Here<'_>) -> Option<Value> {
        Some(json!(
            crate::model::time::now_local()
                .format("%A, %-d %B %Y")
                .to_string()
        ))
    }

    fn first(&self, now: &Value, _: &Here<'_>) -> String {
        format!("Today is {}.", now.as_str().unwrap_or_default())
    }

    fn changed(&self, _: &Value, now: &Value, here: &Here<'_>) -> String {
        self.first(now, here)
    }
}

struct Git;

impl Fact for Git {
    fn key(&self) -> &'static str {
        "git"
    }

    fn read(&self, here: &Here<'_>) -> Option<Value> {
        let (branch, commit) = head_of(&here.boot.places)?;
        Some(json!({ "branch": branch, "commit": commit }))
    }

    fn first(&self, now: &Value, here: &Here<'_>) -> String {
        let mut count = Command::new("git");
        count
            .args(["--no-optional-locks", "-c", "core.fsmonitor=false"])
            .args(["-C", &here.boot.places.root.to_string_lossy()])
            .args(["status", "--porcelain"]);
        let count = crate::model::proc::output(&mut count, COUNT_LIMIT)
            .ok()
            .flatten()
            .map(|out| out.split(|b| *b == b'\n').filter(|l| !l.is_empty()).count());
        let changed = match count {
            None => String::new(),
            Some(0) => ", nothing uncommitted".to_owned(),
            Some(1) => ", 1 uncommitted file".to_owned(),
            Some(n) => format!(", {n} uncommitted files"),
        };
        format!(
            "Git: branch {} at {}{changed}, as the session began.",
            words(now, "branch"),
            words(now, "commit")
        )
    }

    fn changed(&self, _: &Value, now: &Value, here: &Here<'_>) -> String {
        if here.ran {
            // Most likely its own doing, and it saw what the command said.
            return String::new();
        }
        format!(
            "Somebody else has moved git to branch {} at {}.",
            words(now, "branch"),
            words(now, "commit")
        )
    }
}

/// The branch and the commit, read from git's own files: it is asked before every request.
fn head_of(places: &Places) -> Option<(String, String)> {
    let dot = places.root.join(".git");
    let folder = match std::fs::read_to_string(&dot) {
        // A worktree's or a submodule's: a file that says where the folder is.
        Ok(text) => places.root.join(text.trim().strip_prefix("gitdir: ")?),
        Err(_) => dot,
    };
    let head = std::fs::read_to_string(folder.join("HEAD")).ok()?;
    let short = |commit: &str| commit.trim().chars().take(9).collect::<String>();
    let Some(name) = head.trim().strip_prefix("ref: ") else {
        return Some(("(none)".to_owned(), short(&head)));
    };
    let common: PathBuf = std::fs::read_to_string(folder.join("commondir"))
        .map_or_else(|_| folder.clone(), |at| folder.join(at.trim()));
    let commit = std::fs::read_to_string(common.join(name))
        .ok()
        .or_else(|| packed(&common, name))
        .map_or_else(|| "no commit yet".to_owned(), |commit| short(&commit));
    let branch = name.strip_prefix("refs/heads/").unwrap_or(name);
    Some((branch.to_owned(), commit))
}

fn packed(folder: &Path, name: &str) -> Option<String> {
    let refs = std::fs::read_to_string(folder.join("packed-refs")).ok()?;
    refs.lines()
        .filter_map(|line| line.split_once(' '))
        .find(|(_, of)| *of == name)
        .map(|(commit, _)| commit.to_owned())
}

struct Model;

impl Fact for Model {
    fn key(&self) -> &'static str {
        "model"
    }

    fn read(&self, here: &Here<'_>) -> Option<Value> {
        let served = here.served.filter(|s| !s.model.is_empty())?;
        Some(json!({ "name": served.model, "window": served.window }))
    }

    fn first(&self, now: &Value, _: &Here<'_>) -> String {
        let window = now.get("window").and_then(Value::as_u64);
        let window = window.map_or_else(
            || "the size of its window is not known, 128000 tokens are assumed".to_owned(),
            |n| format!("its window is {n} tokens"),
        );
        format!("The model is {}; {window}.", words(now, "name"))
    }

    fn changed(&self, was: &Value, now: &Value, here: &Here<'_>) -> String {
        // The window is read from another place, and may be known later than the name.
        if words(was, "name") == words(now, "name") {
            return String::new();
        }
        self.first(now, here)
    }
}

/// What may be done without asking, and where commands can write.
struct Leave;

impl Fact for Leave {
    fn key(&self) -> &'static str {
        "mode"
    }

    fn read(&self, here: &Here<'_>) -> Option<Value> {
        let laws = here.cx.gate.laws();
        Some(json!({
            "mode": here.cx.gate.mode().word(),
            "writes": laws.fence.named(),
            "missing": laws.fence.missing(),
        }))
    }

    fn first(&self, now: &Value, here: &Here<'_>) -> String {
        let writes = now.get("writes").and_then(Value::as_array);
        let writes: Vec<&str> = writes
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        let is_boxed = here.cx.journal.opened().image.is_some();
        let fence = match now.get("missing").and_then(Value::as_str) {
            _ if is_boxed => format!(
                "You work in a container: {}, your home folder, which stays from one session to the next, and temporary folders can be written, and nothing else. A program that is missing goes into the home folder, or for good into what the project's `[box]` in .cdeck/project.toml is built from.",
                writes.join(", ")
            ),
            Some(why) => format!(
                "Nothing holds commands back on this machine ({why}): write only in {} and in temporary folders.",
                writes.join(", ")
            ),
            None => format!(
                "Commands can write only in {}, in temporary folders and in the caches of tools.",
                writes.join(", ")
            ),
        };
        format!("{fence} {}", self.mode(now, here))
    }

    fn changed(&self, was: &Value, now: &Value, here: &Here<'_>) -> String {
        if words(was, "mode") == words(now, "mode") {
            return self.first(now, here);
        }
        if words(was, "mode") == Mode::Plan.word() && here.cx.journal.opened().parent.is_none() {
            return format!("{AGREED} {}", self.mode(now, here));
        }
        self.mode(now, here)
    }
}

/// What is due when the person ends plan mode.
const AGREED: &str = "The user has left plan mode. Where that is their yes to a plan, write it into the plan's Record with the date and their words, set its status, and commit the plan by itself before the first change: it is the project's record of what people asked for and decided. Where they want something else, the Record says so.";

impl Leave {
    #[allow(clippy::unused_self)] // it belongs to the fact
    fn mode(&self, now: &Value, here: &Here<'_>) -> String {
        match Mode::of(&words(now, "mode")) {
            Some(Mode::Plan) if here.cx.journal.opened().parent.is_some() => {
                "Whoever started you is planning: change nothing, read what you need and answer.".to_owned()
            }
            Some(Mode::Plan) => format!(
                "The session is in plan mode: change nothing but the plan, a file of its own in the project's `{PLANS}/`. The skill `plan` leads it, one phase after the other. The user leaves plan mode when they agree."
            ),
            Some(Mode::Ask) => {
                "The user is asked before a file is changed or something leaves these folders.".to_owned()
            }
            Some(Mode::Edits) => "The user is asked before something leaves these folders.".to_owned(),
            Some(Mode::Auto) => {
                "The user is not at hand: what leaves these folders is checked against what they asked for, and may be refused.".to_owned()
            }
            Some(Mode::Bypass) | None => "Nothing is asked: take care.".to_owned(),
        }
    }
}

/// The instruction files, which the frozen text has as they were.
struct Follow;

impl Follow {
    fn texts(here: &Here<'_>) -> Vec<(String, String)> {
        let always = here.now.instructions.always.iter();
        let rules = here.now.taught.rules.iter().filter(|r| r.when.is_none());
        always
            .map(|t| (t.path.display().to_string(), t.text.clone()))
            .chain(rules.map(|r| {
                (
                    r.path.display().to_string(),
                    format!("{}\n{}", r.about, r.body),
                )
            }))
            .collect()
    }
}

impl Fact for Follow {
    fn key(&self) -> &'static str {
        "instructions"
    }

    fn read(&self, here: &Here<'_>) -> Option<Value> {
        let marks: BTreeMap<String, String> = Self::texts(here)
            .into_iter()
            .map(|(path, text)| (path, mark([text.as_bytes()])))
            .collect();
        Some(json!(marks))
    }

    fn first(&self, _: &Value, _: &Here<'_>) -> String {
        String::new()
    }

    fn changed(&self, was: &Value, now: &Value, here: &Here<'_>) -> String {
        let (changed, gone) = differs(was, now);
        let texts = Self::texts(here);
        let mut out: Vec<String> = texts
            .iter()
            .filter(|(path, _)| changed.contains(&path.as_str()))
            .map(|(path, text)| format!("{path} was changed. It now says:\n\n{text}"))
            .collect();
        out.extend(
            gone.iter()
                .map(|path| format!("{path} no longer holds: it was removed.")),
        );
        out.join("\n\n")
    }
}

struct Skills;

impl Fact for Skills {
    fn key(&self) -> &'static str {
        "skills"
    }

    fn read(&self, here: &Here<'_>) -> Option<Value> {
        let marks: BTreeMap<&str, String> = here
            .now
            .skills
            .iter()
            .filter(|s| s.offered)
            .map(|s| (s.name.as_str(), mark([s.about.as_bytes()])))
            .collect();
        Some(json!(marks))
    }

    fn first(&self, _: &Value, _: &Here<'_>) -> String {
        String::new()
    }

    fn changed(&self, was: &Value, now: &Value, here: &Here<'_>) -> String {
        let (changed, gone) = differs(was, now);
        let skills = here.now.skills.iter();
        let mut out: Vec<String> = skills
            .filter(|s| changed.contains(&s.name.as_str()))
            .map(|s| {
                format!(
                    "There is a new skill, {}: {}",
                    s.name,
                    first_sentence(&s.about, 300)
                )
            })
            .collect();
        if !gone.is_empty() {
            out.push(format!("No longer there as a skill: {}.", gone.join(", ")));
        }
        out.join("\n")
    }
}

struct Roles;

impl Roles {
    /// Each role with when it is for, as far as there is room; the rest by name.
    fn lines<'a>(roles: impl Iterator<Item = &'a Role>) -> String {
        let mut out = String::new();
        let mut rest = Vec::new();
        for role in roles {
            let line = format!("\n- {}: {}", role.name, first_sentence(&role.about, 160));
            if out.len() + line.len() <= ROLES {
                out.push_str(&line);
            } else {
                rest.push(role.name.as_str());
            }
        }
        if !rest.is_empty() {
            let _ = write!(out, "\n- also {}", rest.join(", "));
        }
        out
    }
}

impl Fact for Roles {
    fn key(&self) -> &'static str {
        "roles"
    }

    fn read(&self, here: &Here<'_>) -> Option<Value> {
        // A child starts none.
        if here.cx.journal.opened().parent.is_some() {
            return None;
        }
        let roles = here.now.roles.iter();
        let marks: BTreeMap<&str, String> = roles
            .map(|role| (role.name.as_str(), mark([role.about.as_bytes()])))
            .collect();
        Some(json!(marks))
    }

    fn first(&self, _: &Value, here: &Here<'_>) -> String {
        if here.now.roles.is_empty() {
            return String::new();
        }
        format!(
            "Besides `reader`, a child of `task` can have one of these roles:{}",
            Self::lines(here.now.roles.iter())
        )
    }

    fn changed(&self, was: &Value, now: &Value, here: &Here<'_>) -> String {
        let (changed, gone) = differs(was, now);
        let new = here.now.roles.iter();
        let new = Self::lines(new.filter(|role| changed.contains(&role.name.as_str())));
        let mut out = Vec::new();
        if !new.is_empty() {
            out.push(format!("New roles for a child of `task`:{new}"));
        }
        if !gone.is_empty() {
            out.push(format!("No longer there as a role: {}.", gone.join(", ")));
        }
        out.join("\n")
    }
}

/// The key under which the end of a background command is told.
#[must_use]
pub fn job(pile: &PileId) -> String {
    format!("job.{pile}")
}

/// The background commands that ended and are not told yet; they are from here on.
#[must_use]
pub fn jobs(cx: &Cx) -> Vec<Body> {
    let ended = cx.jobs.news(&cx.piles).into_iter();
    ended
        .map(|ended| {
            let quoted = (!ended.output.is_empty()).then_some(ended.output);
            tell(&job(&ended.pile), json!(true), ended.how, quoted)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::super::boot::testkit::{Scratch, scratch};
    use super::super::tools::testkit;
    use super::*;
    use crate::model::env::Env;

    struct Rig {
        _dir: tempfile::TempDir,
        at: Scratch,
        cx: Cx,
        boot: Boot,
        told: BTreeMap<String, Value>,
        ran: bool,
        used: Option<u64>,
        machines: Option<Around>,
    }

    impl Rig {
        fn new() -> Self {
            let at = scratch("");
            at.work("CLAUDE.md", "Use tabs.");
            at.work(".git/HEAD", "ref: refs/heads/main\n");
            at.work(".git/refs/heads/main", "0123456789abcdef\n");
            let (dir, mut cx) = testkit::cx();
            cx.cwd.clone_from(&at.places.cwd);
            let boot = Boot::read(at.places.clone(), &Env::from_pairs([])).unwrap();
            Self {
                _dir: dir,
                at,
                cx,
                boot,
                told: BTreeMap::new(),
                ran: false,
                used: None,
                machines: None,
            }
        }

        /// What is told now, as `key: text`, without what needs no word.
        fn tell(&mut self) -> Vec<String> {
            let here = Here {
                boot: &self.boot,
                cx: &self.cx,
                guide: Guide::Full,
                served: None,
                used: self.used,
                within: None,
                ran: self.ran,
                now: Sources::read(&self.boot),
                machines: self.machines.clone(),
            };
            let mut said = Vec::new();
            for body in news(&self.told, &here) {
                let Body::Told {
                    key,
                    value,
                    text,
                    quoted,
                } = body
                else {
                    panic!("{body:?}")
                };
                if !text.is_empty() {
                    said.push(format!("{key}: {text}{}", quoted.unwrap_or_default()));
                }
                if !value.is_null() {
                    self.told.insert(key, value);
                }
            }
            said
        }
    }

    #[test]
    fn what_an_earlier_session_left_is_told_as_a_claim_and_what_this_one_writes_is_not() {
        let mut rig = Rig::new();
        rig.at.work("tmp/HANDOVER.md", "next: the parser");
        rig.at.work(".cdeck/space.toml", "");
        let now = super::super::wake::now_ms() / 1000;
        let measured = json!({ "at": now - 3600, "over": ["target: 90 GiB, ceiling 10"] });
        rig.at.work("tmp/space.json", &measured.to_string());
        let said = rig.tell().into_iter().find(|s| s.starts_with("handed"));
        let said = said.unwrap();
        for part in ["Each line is a claim", "next: the parser", "target: 90 GiB"] {
            assert!(said.contains(part), "{said}");
        }
        rig.at.work("tmp/HANDOVER.md", "next: something else");
        assert!(!rig.tell().iter().any(|s| s.starts_with("handed")));
        let mut empty = Rig::new();
        empty.tell();
        empty.at.work("tmp/HANDOVER.md", "mine");
        assert!(!empty.tell().iter().any(|s| s.starts_with("handed")));
    }

    #[test]
    fn each_is_told_once_and_again_only_when_it_changed() {
        let mut rig = Rig::new();
        let first = rig.tell();
        let keys: Vec<&str> = first.iter().map(|t| t.split(':').next().unwrap()).collect();
        assert_eq!(keys, ["place", "date", "git", "mode"], "{first:?}");
        assert!(first[2].contains("branch main at 012345678"));
        assert_eq!(rig.tell(), Vec::<String>::new());
        rig.at.work("CLAUDE.md", "Use spaces.");
        rig.at.work(
            ".claude/skills/go/SKILL.md",
            "---\ndescription: Goes.\n---\nx",
        );
        rig.used = Some(60);
        let changed = rig.tell();
        assert_eq!(changed.len(), 3, "{changed:?}");
        assert!(changed[0].starts_with("room: 50%"));
        assert!(changed[1].ends_with("Use spaces."));
        assert_eq!(changed[2], "skills: There is a new skill, go: Goes.");
        std::fs::remove_file(rig.at.places.root.join("CLAUDE.md")).unwrap();
        rig.used = Some(20);
        let gone = rig.tell();
        assert_eq!(gone.len(), 1, "{gone:?}");
        assert!(gone[0].ends_with("no longer holds: it was removed."));
        assert_eq!(rig.tell(), Vec::<String>::new());
    }

    #[test]
    fn other_machines_are_told_once_and_then_only_what_is_otherwise() {
        let mut rig = Rig::new();
        rig.tell();
        let with = |others: &[(&str, &str)]| {
            let others = others
                .iter()
                .map(|(name, is)| ((*name).into(), (*is).into()));
            Some(Around {
                here: "den (macos arm64)".to_owned(),
                others: others.collect(),
                ..Around::default()
            })
        };
        rig.machines = with(&[]);
        assert_eq!(rig.tell(), Vec::<String>::new(), "there is no other");
        rig.machines = with(&[("lab", "linux; A6000 (48 GB)")]);
        let said = rig.tell();
        assert_eq!(said.len(), 1, "{said:?}");
        for part in [
            "You are on den (macos",
            "\n- lab: linux; A6000 (48 GB)\n",
            "`fleet.start`",
        ] {
            assert!(said[0].contains(part), "{part:?} is not in {said:?}");
        }
        assert_eq!(rig.tell(), Vec::<String>::new());
        rig.machines = with(&[("hall", "windows")]);
        assert_eq!(
            rig.tell(),
            ["fleet: The user's machine hall: windows.\nNo longer among the user's machines: lab."]
        );
        rig.machines = None;
        assert_eq!(
            rig.tell(),
            Vec::<String>::new(),
            "the daemon was not reached"
        );
    }

    #[test]
    fn a_commit_of_its_own_is_no_news_and_one_of_somebody_else_is() {
        let mut rig = Rig::new();
        rig.tell();
        rig.at.work(".git/refs/heads/main", "1111111111111111\n");
        rig.ran = true;
        assert_eq!(rig.tell(), Vec::<String>::new());
        rig.ran = false;
        rig.at.work(".git/refs/heads/main", "2222222222222222\n");
        assert_eq!(
            rig.tell(),
            ["git: Somebody else has moved git to branch main at 222222222."]
        );
    }

    #[test]
    fn a_file_brings_its_folders_instructions_once_and_a_strangers_change_is_quoted() {
        let mut rig = Rig::new();
        rig.at.work("db/CLAUDE.md", "Never drop.");
        rig.at.work("db/a.sql", "one\ntwo\n");
        rig.tell();
        let file = rig.at.places.cwd.join("db/a.sql");
        rig.cx.files.saw(&file);
        let told = rig.tell();
        assert_eq!(told.len(), 1, "{told:?}");
        assert!(told[0].ends_with("Never drop."));
        rig.cx.files.saw(&file);
        assert_eq!(rig.tell(), Vec::<String>::new());
        rig.at.work("db/a.sql", "one\nthree more\n");
        let told = rig.tell();
        assert_eq!(told.len(), 1, "{told:?}");
        assert!(told[0].contains("Somebody else has changed db/a.sql"));
        assert!(told[0].contains("+ three more"), "{told:?}");
    }
}
