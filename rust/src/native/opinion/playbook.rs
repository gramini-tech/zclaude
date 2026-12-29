//! A skill with phases whose exits are held: `playbook.json` beside its `SKILL.md` names the
//! phases, each a section of the skill that is told while it runs, and what must hold to leave
//! it. The exits are judged from the session's log and the files, never from what the model says.

use std::path::Path;

use serde::Deserialize;
use serde_json::json;

mod exits;
mod record;
mod seen;
mod standing;
mod text;
mod verdict;

pub use standing::{open_phase, unrecorded};
use text::{section, span};

use super::Work;
use crate::native::boot::skills::Skill;
use crate::native::prompt::around;
use crate::native::tools::{Cx, resolve};
use crate::session::event::Body;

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
    /// The verdict of a child that was given these words stands in this section as it was said, and
    /// lets the work go on.
    Verdict { section: String, reader: String },
    /// What the person has said since the skill began is quoted in this section.
    Record(String),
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

fn book_of(
    skill: &Skill,
    dir: &Path,
    raw: &str,
    arguments: Option<&str>,
    cx: &Cx,
) -> Result<(Playbook, String), String> {
    let text = skill.text(arguments.unwrap_or_default(), &around(cx));
    let text = text.map_err(|error| format!("{}: {error}", skill.path.display()))?;
    let book = Playbook::read(raw, dir, &text);
    let book = book.map_err(|what| format!("{}/playbook.json: {what}", dir.display()))?;
    Ok((book, text))
}

fn next(
    skill: &Skill,
    dir: &Path,
    raw: &str,
    arguments: Option<&str>,
    cx: &Cx,
) -> Result<Leaving, String> {
    let (book, text) = book_of(skill, dir, raw, arguments, cx)?;
    let key = stage_of(&skill.name);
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
                Hold::Run(command) => exits::failing(&command, cx).await,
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

/// The key under which a skill's phases that are done are told.
#[must_use]
pub fn stage_of(skill: &str) -> String {
    format!("{STAGE}{skill}")
}

/// The phases that are done of a skill that was begun.
fn done_of(work: &Work<'_>, stage: &str) -> Option<Vec<String>> {
    work.events.iter().rev().find_map(|e| match &e.body {
        Body::Told { key, value, .. } if key == stage => serde_json::from_value(value.clone()).ok(),
        _ => None,
    })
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
}

#[cfg(test)]
#[path = "playbook_tests.rs"]
mod tests;
