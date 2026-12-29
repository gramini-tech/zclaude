//! What is worth ringing a pocket for, read from the deck as every page reads it: a question that
//! waits, a team that failed, one that finished and stands still, and what a team wants you to know
//! wherever you are. Each is told once.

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

/// Something of a team that is worth telling.
struct Told<'a> {
    /// What it is, for its key.
    what: String,
    /// What the team does.
    does: &'static str,
    body: &'a str,
    waits: bool,
    since: i64,
    /// How long it has to be so before it is told.
    after_ms: i64,
}

fn number(value: &Value, at: &str) -> Option<i64> {
    value.pointer(at).and_then(Value::as_i64)
}

/// The questions that a team waits for.
fn asks(row: &Value, now: i64) -> impl Iterator<Item = Told<'_>> {
    let asks = row.pointer("/now/asks").and_then(Value::as_array);
    asks.into_iter().flatten().map(move |ask| Told {
        what: format!("ask/{}", text(ask, "/id")),
        does: "asks",
        body: text(ask, "/title"),
        waits: true,
        since: number(ask, "/at_ms").unwrap_or(now),
        after_ms: SETTLES_MS,
    })
}

/// The line for the phone that a team wrote last.
fn rang(row: &Value) -> Option<Told<'_>> {
    Some(Told {
        what: format!("rang/{}", number(row, "/now/rang/seq")?),
        does: "says",
        body: text(row, "/now/rang/text"),
        waits: false,
        since: number(row, "/now/rang/at_ms")?,
        after_ms: 0,
    })
}

/// How a team came to stand still.
fn stands(row: &Value) -> Option<Told<'_>> {
    let (what, does, body, after_ms) = match text(row, "/now/state") {
        "failed" => ("failed", "stopped", "/now/fault/what", SETTLES_MS),
        "idle" if is_finished(row) => ("done", "finished", "/now/last", STANDS_MS),
        _ => return None,
    };
    Some(Told {
        what: format!("{what}/{}", number(row, "/now/seq").unwrap_or_default()),
        does,
        body: text(row, body),
        waits: what == "failed",
        since: number(row, "/now/at_ms").unwrap_or_default(),
        after_ms,
    })
}

fn read_row(read: &mut Read, machine: &Value, row: &Value, now: i64) {
    let is = |what: &str| machine.get(what) == Some(&Value::Bool(true));
    let id = text(row, "/opened/id");
    let place = if is("me") {
        id.to_owned()
    } else {
        format!("{}/{id}", text(machine, "/id"))
    };
    let team = project(text(row, "/opened/cwd"));
    let label = text(machine, "/label");
    let news = rang(row).into_iter().chain(stands(row));
    let news = news.filter(|told| now.saturating_sub(told.since) <= NEWS_MS);
    for told in asks(row, now).chain(news) {
        let notice = Notice {
            key: format!("{}/{id}", told.what),
            title: format!("{team} on {label} {}", told.does),
            body: short(told.body),
            to: format!("#session/{place}"),
            waits: told.waits,
        };
        if is("up") {
            read.add(notice, (told.since, told.after_ms), now);
        } else {
            // What a machine that is away said last is not news, and was not taken back either.
            read.so.insert(notice.key);
        }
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
