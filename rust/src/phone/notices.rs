//! What is worth ringing a pocket for, read from the deck as every page reads it: a question that
//! waits, a team that failed, one that finished and stands still, and what a team wants you to know
//! wherever you are. Each is told once.

use std::collections::BTreeSet;

use serde::Serialize;
use serde_json::Value;

use crate::inbox::post::Loud;

/// A question that you answer where you sit should not ring your pocket.
const SETTLES_MS: i64 = 30_000;
/// A team that finished and was given nothing new for so long stands still.
const STANDS_MS: i64 = 10 * 60_000;
/// What came to an end longer ago is no news.
const NEWS_MS: i64 = 60 * 60_000;
/// Whoever showed a sign so lately sees it there.
pub const AT_A_SCREEN_MS: i64 = 60_000;
/// The longest that a device may have been told nothing, by its quiet hours.
const QUIET_MAX_MS: i64 = 24 * 60 * 60_000;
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
    /// The conversation that it stands in.
    pub room: String,
    /// Something stands still until you answer.
    #[serde(skip)]
    pub waits: bool,
    /// Since when it is so, for what is no news any more after a while.
    #[serde(skip)]
    pub came_ms: Option<i64>,
}

impl Notice {
    /// Whether it is still news; `since` says from when that counts for whoever is told.
    pub(super) fn is_news(&self, since: impl Fn(i64) -> i64, now: i64) -> bool {
        self.came_ms
            .is_none_or(|came| now.saturating_sub(since(came)) <= NEWS_MS)
    }
}

/// What the person made of a conversation.
#[derive(Debug, Clone, Copy, Default)]
pub struct Talk {
    /// When they last looked at it or wrote in it.
    pub seen_ms: i64,
    pub loud: Loud,
}

impl Talk {
    /// Whether they are to be told of it.
    fn wants(self, told: &Told<'_>) -> bool {
        let is_seen = told.is_news && self.seen_ms >= told.since;
        match self.loud {
            Loud::All => !is_seen,
            Loud::Asks => told.waits && !is_seen,
            Loud::Nothing => false,
        }
    }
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

/// How long the person counts as being at a screen still. `None`: they are not.
#[must_use]
pub fn at_a_screen(deck: &Value, now: i64) -> Option<i64> {
    let ago = now.saturating_sub(number(deck, "/you/ms")?).max(0);
    (ago < AT_A_SCREEN_MS).then(|| AT_A_SCREEN_MS - ago)
}

/// Read the deck, as `GET machines` gives it; `talk`: the conversation of a main agent's session.
#[must_use]
pub fn read(deck: &Value, talk: &dyn Fn(&str) -> Talk, now: i64) -> Read {
    let mut read = Read::default();
    let machines = deck.get("machines").and_then(Value::as_array);
    for machine in machines.into_iter().flatten() {
        let teams = machine.pointer("/is/teams").and_then(Value::as_array);
        for row in teams.into_iter().flatten() {
            read_row(&mut read, machine, (row, talk(lead_of(row))), now);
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
    /// Something that came to pass; else it is so until somebody ends it.
    is_news: bool,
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
        is_news: false,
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
        is_news: true,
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
        is_news: true,
        since: number(row, "/now/at_ms").unwrap_or_default(),
        after_ms,
    })
}

/// The session whose conversation this one's things stand in.
fn lead_of(row: &Value) -> &str {
    let root = text(row, "/opened/root");
    if root.is_empty() {
        text(row, "/opened/id")
    } else {
        root
    }
}

fn read_row(read: &mut Read, machine: &Value, (row, talk): (&Value, Talk), now: i64) {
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
    let news = news.filter(|told| now.saturating_sub(told.since) <= NEWS_MS + QUIET_MAX_MS);
    let all = asks(row, now).chain(news).filter(|told| talk.wants(told));
    for told in all {
        let notice = Notice {
            key: format!("{}/{id}", told.what),
            title: format!("{team} on {label} {}", told.does),
            body: short(told.body),
            to: format!("#session/{place}"),
            room: lead_of(row).to_owned(),
            waits: told.waits,
            came_ms: told.is_news.then_some(told.since),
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
    let is_lead = lead_of(row) == text(row, "/opened/id");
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
