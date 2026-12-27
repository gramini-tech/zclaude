//! A skill with phases whose exits are held: `playbook.json` beside its `SKILL.md` names the
//! phases, each a section of the skill that is told while it runs, and what must hold to leave
//! it. The exits are judged from the session's log and the files, never from what the model says.

use std::path::{Component, Path, PathBuf};

use serde::Deserialize;
use serde_json::{Value, json};

mod text;

use text::{has_ending, paths_in, section, span, table};

use super::{Step, Work};
use crate::native::boot::skills::Skill;
use crate::native::command::parts;
use crate::native::tools::shell::{Shell, WHOLE};
use crate::native::tools::{Cx, resolve};
use crate::session::block::{Block, say_all};
use crate::session::event::{Author, Body, RunEnd};
use crate::session::list::Item;

/// What `look` writes when it shows a part of a file.
const CUT: [&str; 2] = ["[lines ", "more lines:"];
/// Before the name of a skill: the phases of it that are done.
const STAGE: &str = "stage.";

/// A skill's phases and their exits.
#[derive(Debug, Deserialize)]
struct Playbook {
    /// Where the skill writes its tables, from the project's root. Its name may hold a `*`, and
    /// the file written last is the one.
    document: Option<String>,
    phases: Vec<Phase>,
}

#[derive(Debug, Deserialize)]
struct Phase {
    id: String,
    /// The start of a heading of the skill.
    section: String,
    exit: Vec<Exit>,
}

/// What must hold to leave a phase.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Exit {
    /// Opened in this session, whole. A file that is not there asks for nothing.
    Read(String),
    /// Every path named in this section of the document was opened.
    ListWasRead(String),
    /// There, with these headings; the document when no path is given.
    File {
        path: Option<String>,
        #[serde(default)]
        headings: Vec<String>,
    },
    /// A table under this heading of the document, with a row and no empty cell.
    Table(String),
    /// A row in the table under this heading for each item on the list.
    Asks(String),
    /// This command succeeds.
    Run(String),
    /// A child that was given these words has answered.
    Reader(String),
}

/// Something that keeps a phase from being left.
enum Hold {
    Unmet(String),
    /// Unless this command succeeds.
    Run(String),
}

/// A phase about to be left, or a skill about to begin, which nothing holds.
struct Leaving {
    key: String,
    /// The phases that are done then.
    done: Vec<String>,
    /// What is told of the next one.
    told: String,
    section: String,
    holds: Vec<Hold>,
}

/// What a skill says next: its first phase, or the one after a phase whose exits hold. `None`
/// for a skill without phases. It begins anew with `arguments`, as the person uses it.
pub async fn open(
    skill: &Skill,
    arguments: Option<&str>,
    cx: &Cx,
) -> Option<Result<String, String>> {
    let (skill, arguments) = (skill.clone(), arguments.map(str::to_owned));
    let leaving = cx.blocking(move |cx| {
        let dir = skill.path.parent()?;
        let raw = std::fs::read_to_string(dir.join("playbook.json")).ok()?;
        (!cx.past.is_off()).then(|| next(&skill, dir, &raw, arguments.as_deref(), cx))
    });
    Some(match leaving.await? {
        Ok(leaving) => leaving.go(cx).await,
        Err(why) => Err(why),
    })
}

fn next(
    skill: &Skill,
    dir: &Path,
    raw: &str,
    arguments: Option<&str>,
    cx: &Cx,
) -> Result<Leaving, String> {
    let text = skill.text(arguments.unwrap_or_default());
    let text = text.map_err(|error| format!("{}: {error}", skill.path.display()))?;
    let book = Playbook::read(raw, dir, &text)
        .map_err(|what| format!("{}/playbook.json: {what}", dir.display()))?;
    let key = format!("{STAGE}{}", skill.name);
    let done = match arguments {
        Some(_) => None,
        None => cx.past.judge(cx, |work| done_of(work, &key)).flatten(),
    };
    let is_new = done.is_none();
    let mut done = done.unwrap_or_default();
    let mut left = book.phases.iter().filter(|p| !done.contains(&p.id));
    let (phase, after) = (left.next(), left.next());
    let Some(phase) = phase else {
        return Err(format!(
            "Every phase of {0} is done. The user begins it anew with /{0}.",
            skill.name
        ));
    };
    let (told, holds) = if is_new {
        let told = format!(
            "{}\n\nThis skill goes one phase at a time. When what a phase asks for is done, use `more` with `skill: \"{}\"` again: it checks that and gives the next one.\n\n{}",
            book.outside(&text),
            skill.name,
            section(&text, &phase.section).unwrap_or_default()
        );
        (told, vec![])
    } else {
        done.push(phase.id.clone());
        let told = after
            .and_then(|phase| section(&text, &phase.section))
            .unwrap_or_else(|| "That was the last phase.".to_owned());
        let exits = phase.exit.iter();
        (
            told,
            exits.flat_map(|exit| book.holds(exit, &text, cx)).collect(),
        )
    };
    Ok(Leaving {
        key,
        done,
        told,
        section: phase.section.clone(),
        holds,
    })
}

impl Leaving {
    async fn go(self, cx: &Cx) -> Result<String, String> {
        let mut unmet = String::new();
        for hold in self.holds {
            let why = match hold {
                Hold::Unmet(why) => Some(why),
                Hold::Run(command) => failing(&command, cx).await,
            };
            if let Some(why) = why {
                unmet.push_str("\n- ");
                unmet.push_str(&why);
            }
        }
        if !unmet.is_empty() {
            return Err(format!("{:?} is not done yet:{unmet}", self.section));
        }
        let record = Body::Told {
            key: self.key,
            value: json!(self.done),
            text: String::new(),
            quoted: None,
        };
        let written = cx.journal.append(record);
        written
            .map(|_| self.told)
            .map_err(|error| error.to_string())
    }
}

/// The phases that are done of a skill that was begun.
fn done_of(work: &Work<'_>, stage: &str) -> Option<Vec<String>> {
    work.events.iter().rev().find_map(|e| match &e.body {
        Body::Told { key, value, .. } if key == stage => serde_json::from_value(value.clone()).ok(),
        _ => None,
    })
}

/// One name for a file however it is written.
fn plain(cwd: &Path, path: &str) -> PathBuf {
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

impl Playbook {
    /// Read it, and see that it can be followed: `text` is the skill's.
    fn read(raw: &str, dir: &Path, text: &str) -> Result<Self, String> {
        let dir = json!(dir.to_string_lossy()).to_string();
        let raw = raw.replace("${CLAUDE_SKILL_DIR}", dir.trim_matches('"'));
        let book: Self = serde_json::from_str(&raw).map_err(|error| error.to_string())?;
        if book.phases.is_empty() {
            return Err("it names no phase".to_owned());
        }
        for (n, phase) in book.phases.iter().enumerate() {
            if book.phases.iter().take(n).any(|p| p.id == phase.id) {
                return Err(format!("two phases are called {:?}", phase.id));
            }
            if span(text, &phase.section).is_none() {
                return Err(format!("no heading starts with {:?}", phase.section));
            }
        }
        Ok(book)
    }

    /// The skill without its phases.
    fn outside(&self, text: &str) -> String {
        let phases = self.phases.iter().map(|p| &p.section);
        let phases: Vec<_> = phases.filter_map(|name| span(text, name)).collect();
        let lines = text.lines().enumerate();
        let lines = lines.filter(|(n, _)| !phases.iter().any(|p| p.contains(n)));
        let lines: Vec<&str> = lines.map(|(_, line)| line).collect();
        lines.join("\n").trim_end().to_owned()
    }

    /// The document's name as it is written here, and its text.
    fn document(&self, root: &Path) -> Result<(&str, String), String> {
        let name = self.document.as_deref().unwrap_or_default();
        let (folder, file) = name.rsplit_once('/').unwrap_or(("", name));
        let glob = globset::Glob::new(file).map(|g| g.compile_matcher());
        let entries = std::fs::read_dir(root.join(folder)).into_iter().flatten();
        let fits = entries.flatten().filter(|entry| {
            let glob = glob.as_ref();
            glob.is_ok_and(|g| g.is_match(entry.file_name()))
        });
        let last = fits.max_by_key(|entry| entry.metadata().and_then(|m| m.modified()).ok());
        let text = last.and_then(|entry| std::fs::read_to_string(entry.path()).ok());
        text.map(|text| (name, text))
            .ok_or_else(|| format!("`{name}` is not written yet"))
    }

    /// The file at `path`, or the document where none is named.
    fn file<'a>(&'a self, root: &Path, path: Option<&'a str>) -> Result<(&'a str, String), String> {
        let Some(path) = path else {
            return self.document(root);
        };
        std::fs::read_to_string(resolve(root, path))
            .map(|text| (path, text))
            .map_err(|_| format!("`{path}` is not written yet"))
    }

    fn part(&self, root: &Path, name: &str) -> Result<String, String> {
        let (at, text) = self.document(root)?;
        section(&text, name).ok_or_else(|| format!("`{at}` has no section {name:?}"))
    }

    /// What there is of an exit that may hold the phase.
    fn holds(&self, exit: &Exit, skill: &str, cx: &Cx) -> Vec<Hold> {
        let root = &cx.gate.laws().places.root;
        let judged = |look: &dyn Fn(&Work<'_>) -> Vec<String>| {
            Ok(cx.past.judge(cx, |work| look(work)).unwrap_or_default())
        };
        let told = match exit {
            Exit::Read(path) => judged(&|work| {
                let left = unread(work, path, &plain(root, path));
                left.into_iter().collect()
            }),
            Exit::ListWasRead(name) => self
                .part(root, name)
                .or_else(|why| section(skill, name).ok_or(why))
                .and_then(|part| judged(&|work| list_unread(work, root, name, &part))),
            Exit::File { path, headings } => self
                .file(root, path.as_deref())
                .map(|(name, text)| missing(name, &text, headings)),
            Exit::Table(name) => self.part(root, name).map(|part| empty_cells(name, &part)),
            Exit::Asks(name) => self.part(root, name).map(|part| unlisted(name, &part, cx)),
            Exit::Run(command) => return vec![Hold::Run(command.clone())],
            Exit::Reader(words) => judged(&|work| unjudged(work, words)),
        };
        let told = told.unwrap_or_else(|why| vec![why]);
        told.into_iter().map(Hold::Unmet).collect()
    }
}

fn missing(name: &str, text: &str, headings: &[String]) -> Vec<String> {
    let gone = headings.iter().filter(|h| span(text, h).is_none());
    gone.map(|h| format!("`{name}` has no heading {h:?}"))
        .collect()
}

/// The items of the list that have no row in this part's table.
fn unlisted(name: &str, part: &str, cx: &Cx) -> Vec<String> {
    let rows = table(part).concat().join("\n");
    let row = |item: &Item| format!("{name:?} has no row for {}: {}", item.id, item.text());
    let is_left = |item: &&Item| !rows.contains(&item.id.0);
    cx.journal
        .list(|list| list.items().iter().filter(is_left).map(row).collect())
}

fn unjudged(work: &Work<'_>, words: &str) -> Vec<String> {
    let is_read = work.steps().iter().any(|step| was_read(work, step, words));
    let line = format!(
        "no child has judged it: start one (`task`) with `kind: \"review\"` and the words {words:?} in its brief, and wait for it"
    );
    (!is_read).then_some(line).into_iter().collect()
}

fn empty_cells(name: &str, part: &str) -> Vec<String> {
    let mut rows = table(part).into_iter();
    let columns = rows.next().unwrap_or_default();
    let rows: Vec<Vec<String>> = rows.collect();
    if rows.is_empty() {
        return vec![format!("{name:?} has no table with a row")];
    }
    let is_empty = |cell: &String| {
        cell.is_empty() || cell == "?" || (cell.starts_with('<') && cell.ends_with('>'))
    };
    let mut empty = Vec::new();
    for (n, row) in rows.iter().enumerate() {
        for (at, column) in columns.iter().enumerate() {
            if row.get(at).is_none_or(is_empty) {
                empty.push(format!("{name:?}, row {}: {column:?} is empty", n + 1));
            }
        }
    }
    empty
}

/// The command goes through the gate and the fence like one of the model's own.
async fn failing(command: &str, cx: &Cx) -> Option<String> {
    let cx = Cx {
        cwd: cx.gate.laws().places.root.clone(),
        ..cx.clone()
    };
    let run = json!({ "run": command });
    let done = cx.gate.perform(&Shell, None, &run, &cx).await;
    let why = match &done.how {
        RunEnd::Ok => return None,
        RunEnd::Denied(why) => why.clone(),
        _ => say_all(&done.shown),
    };
    Some(format!("`{command}` does not succeed: {}", why.trim()))
}

/// Whether a child that was given these words has answered.
fn was_read(work: &Work<'_>, step: &Step<'_>, words: &str) -> bool {
    let brief = step.input.pointer("/start/brief").and_then(Value::as_str);
    let is_it = step.name == "task" && brief.is_some_and(|b| b.contains(words));
    is_it && {
        let said = step.said();
        work.events.iter().any(|e| {
            matches!(&e.body, Body::Said { id, by: Author::Session { session }, .. }
                if said.contains(session.as_str()) && id.question_of(session).is_none())
        })
    }
}

fn list_unread(work: &Work<'_>, root: &Path, name: &str, part: &str) -> Vec<String> {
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
fn unread(work: &Work<'_>, name: &str, at: &Path) -> Option<String> {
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
        let is_cat = |part: &String| {
            let words = super::words(part);
            words.first().is_some_and(|w| w == "cat") && words.iter().any(|w| plain(cwd, w) == at)
        };
        let is_whole = |b: &Block| matches!(b, Block::Output { len, .. } if *len <= WHOLE);
        let is_it = step.shown.iter().any(is_whole) && parts(command).iter().any(is_cat);
        return is_it.then_some((1, u64::MAX)).into_iter().collect();
    }
    if step.name != "look" {
        return vec![];
    }
    let ops = crate::native::tools::look::operations(step.input);
    // Each has its block in its place; an error there is no `Code`.
    let shown = ops.into_iter().zip(step.shown).filter_map(|(op, shown)| {
        let read = op.get("read")?;
        let Block::Code { text, .. } = shown else {
            return None;
        };
        let is_it = plain(cwd, read.get("path")?.as_str()?) == at;
        let line = |key: &str| read.get(key).and_then(Value::as_u64);
        let from = line("from").unwrap_or(1).max(1);
        let last = text.lines().next_back().unwrap_or_default();
        let is_cut = last.starts_with('[') && CUT.iter().any(|mark| last.contains(mark));
        let to = if is_cut {
            (from + text.lines().count() as u64).saturating_sub(2)
        } else {
            line("to").unwrap_or(u64::MAX)
        };
        is_it.then_some((from, to))
    });
    shown.collect()
}

#[cfg(test)]
#[path = "playbook_tests.rs"]
mod tests;
