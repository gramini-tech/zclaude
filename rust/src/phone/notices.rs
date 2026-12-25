//! What is worth ringing a pocket for, read from the deck as every page reads it: a question that
//! waits, a team that failed, and one that finished and stands still. Each is told once.

use std::collections::BTreeSet;

use serde::Serialize;
use serde_json::Value;

/// A question that you answer where you sit should not ring your pocket.
const SETTLES_MS: i64 = 30_000;
/// A team that finished and was given nothing new for so long stands still.
const STANDS_MS: i64 = 10 * 60_000;
/// What came to an end longer ago is no news.
const NEWS_MS: i64 = 60 * 60_000;
/// More of a line than a phone shows.
const WORDS_MAX: usize = 300;

/// One notice, as the page's worker shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Notice {
    /// The same for the same thing, so that it is told once and shown once.
    pub key: String,
    pub title: String,
    pub body: String,
    /// The place on the page that it is about.
    pub to: String,
    /// Something stands still until you answer.
    #[serde(skip)]
    pub waits: bool,
}

/// What is so now.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Read {
    /// To be told, unless it was.
    pub due: Vec<Notice>,
    /// Everything that is still so, told or not, and too early to tell or not.
    pub so: BTreeSet<String>,
    /// How long until something more is due.
    pub next_ms: Option<i64>,
}

impl Read {
    fn add(&mut self, notice: Notice, (since, waits_ms): (i64, i64), now: i64) {
        self.so.insert(notice.key.clone());
        let left = since.saturating_add(waits_ms).saturating_sub(now);
        if left <= 0 {
            self.due.push(notice);
        } else {
            self.next_ms = Some(self.next_ms.map_or(left, |next| next.min(left)));
        }
    }
}

fn text<'a>(value: &'a Value, at: &str) -> &'a str {
    value
        .pointer(at)
        .and_then(Value::as_str)
        .unwrap_or_default()
}

fn short(words: &str) -> String {
    let line = words.trim();
    let cut = line.floor_char_boundary(WORDS_MAX);
    line.get(..cut).unwrap_or_default().to_owned()
}

/// The last part of a folder's path, on any system.
fn project(cwd: &str) -> &str {
    cwd.rsplit(['/', '\\'])
        .find(|part| !part.is_empty())
        .unwrap_or(cwd)
}

/// Read the deck, as `GET machines` gives it.
#[must_use]
pub fn read(deck: &Value, now: i64) -> Read {
    let mut read = Read::default();
    let machines = deck.get("machines").and_then(Value::as_array);
    for machine in machines.into_iter().flatten() {
        let teams = machine.pointer("/is/teams").and_then(Value::as_array);
        for row in teams.into_iter().flatten() {
            read_row(&mut read, machine, row, now);
        }
    }
    read
}

fn read_row(read: &mut Read, machine: &Value, row: &Value, now: i64) {
    let is_up = machine.get("up") == Some(&Value::Bool(true));
    let is_me = machine.get("me") == Some(&Value::Bool(true));
    let id = text(row, "/opened/id");
    let place = if is_me {
        id.to_owned()
    } else {
        format!("{}/{id}", text(machine, "/id"))
    };
    let team = format!(
        "{} on {}",
        project(text(row, "/opened/cwd")),
        text(machine, "/label")
    );
    let notice = |what: &str, title: String, body: &str, waits: bool| Notice {
        key: format!("{what}/{id}"),
        title,
        body: short(body),
        to: format!("#session/{place}"),
        waits,
    };
    let mut add = |notice: Notice, when: (i64, i64)| {
        if is_up {
            read.add(notice, when, now);
        } else {
            // What a machine that is away said last is not news, and was not taken back either.
            read.so.insert(notice.key);
        }
    };
    let number = |at: &str| row.pointer(at).and_then(Value::as_i64);
    for ask in row
        .pointer("/now/asks")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let what = format!("ask/{}", text(ask, "/id"));
        let since = ask.get("at_ms").and_then(Value::as_i64).unwrap_or(now);
        add(
            notice(&what, format!("{team} asks"), text(ask, "/title"), true),
            (since, SETTLES_MS),
        );
    }
    let since = number("/now/at_ms").unwrap_or_default();
    if now.saturating_sub(since) > NEWS_MS {
        return;
    }
    let seq = number("/now/seq").unwrap_or_default();
    match text(row, "/now/state") {
        "failed" => add(
            notice(
                &format!("failed/{seq}"),
                format!("{team} stopped"),
                text(row, "/now/fault/what"),
                true,
            ),
            (since, SETTLES_MS),
        ),
        "idle" if is_finished(row) => add(
            notice(
                &format!("done/{seq}"),
                format!("{team} finished"),
                text(row, "/now/last"),
                false,
            ),
            (since, STANDS_MS),
        ),
        _ => {}
    }
}

/// Whether nobody but you can set the team going again: it is no member of another one, said
/// something, and waits for neither a wake nor a child.
fn is_finished(row: &Value) -> bool {
    let root = text(row, "/opened/root");
    let is_lead = root.is_empty() || root == text(row, "/opened/id");
    let is_quiet = |at: &str| {
        row.pointer(at)
            .is_none_or(|value| value.is_null() || value.as_i64() == Some(0))
    };
    is_lead
        && !text(row, "/now/last").is_empty()
        && is_quiet("/now/wakes_ms")
        && is_quiet("/now/children")
}

#[cfg(test)]
#[path = "notices_tests.rs"]
mod tests;
