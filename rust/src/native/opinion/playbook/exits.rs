//! What must hold to leave a phase, looked up in the session's log and in the files.

use std::path::Path;

use serde_json::{Value, json};

use super::seen::{list_unread, plain, unread};
use super::text::{section, span, table};
use super::{Exit, Hold, Playbook, record, verdict};
use crate::native::opinion::{Step, Work};
use crate::native::tools::Cx;
use crate::native::tools::shell::Shell;
use crate::session::block::say_all;
use crate::session::event::{Author, Body, Event, RunEnd};
use crate::session::list::Item;

/// What stands against leaving a phase; an error says what could not even be looked at.
type Unmet = Result<Vec<String>, String>;

impl Playbook {
    /// What there is of an exit that may hold the phase.
    pub(super) fn holds(&self, exit: &Exit, skill: &str, cx: &Cx) -> Vec<Hold> {
        let root = &cx.gate.laws().places.root;
        let unmet = match exit {
            Exit::Run(command) => return vec![Hold::Run(command.clone())],
            Exit::Asks(name) => self.part(root, name).map(|part| unlisted(name, &part, cx)),
            Exit::File { .. } | Exit::Table(_) => self.in_the_files(exit, root),
            _ => {
                let look = |work: &Work<'_>| self.in_the_log(exit, skill, work, root);
                cx.past.judge(cx, look).unwrap_or(Ok(vec![]))
            }
        };
        let unmet = unmet.unwrap_or_else(|why| vec![why]);
        unmet.into_iter().map(Hold::Unmet).collect()
    }

    fn in_the_files(&self, exit: &Exit, root: &Path) -> Unmet {
        match exit {
            Exit::File { path, headings } => {
                let (name, text) = self.file(root, path.as_deref())?;
                Ok(missing(name, &text, headings))
            }
            Exit::Table(name) => Ok(empty_cells(name, &self.part(root, name)?)),
            _ => Err(format!("{exit:?} is not looked up in a file")),
        }
    }

    fn in_the_log(&self, exit: &Exit, skill: &str, work: &Work<'_>, root: &Path) -> Unmet {
        let part = |name: &str| self.part(root, name);
        Ok(match exit {
            Exit::Read(path) => {
                let left = unread(work, path, &plain(root, path));
                left.into_iter().collect()
            }
            Exit::ListWasRead(name) => {
                let named = part(name).or_else(|why| section(skill, name).ok_or(why))?;
                list_unread(work, root, name, &named)
            }
            Exit::Reader(words) => unjudged(work, words),
            Exit::Record(name) => record::unquoted(work, name, &part(name)?),
            Exit::Verdict { section, reader } => {
                verdict::unmet(work, reader, section, &part(section)?)
            }
            _ => return Err(format!("{exit:?} is not looked up in the log")),
        })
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
    let is_read = !answers(work, words).is_empty();
    (!is_read).then(|| unasked(words)).into_iter().collect()
}

pub(super) fn unasked(words: &str) -> String {
    format!(
        "no child has judged it: start one (`task`) with `kind: \"review\"` and the words {words:?} in its brief, and wait for it"
    )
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
pub(super) async fn failing(command: &str, cx: &Cx) -> Option<String> {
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

/// What the children that were given these words have answered, the last one last.
pub(super) fn answers(work: &Work<'_>, words: &str) -> Vec<String> {
    let is_it = |step: &&Step<'_>| {
        let brief = step.input.pointer("/start/brief").and_then(Value::as_str);
        step.name == "task" && brief.is_some_and(|b| b.contains(words))
    };
    let started: Vec<String> = work.steps().iter().filter(is_it).map(Step::said).collect();
    let answer = |event: &&Event| match &event.body {
        Body::Said {
            id,
            by: Author::Session { session },
            content,
        } if started.iter().any(|said| said.contains(session.as_str()))
            && id.question_of(session).is_none() =>
        {
            Some(say_all(content))
        }
        _ => None,
    };
    work.events.iter().filter_map(answer).collect()
}
