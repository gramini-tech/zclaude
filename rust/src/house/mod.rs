//! The house: the session that keeps a project's own rules and memory in `.cdeck/`. One run is
//! four steps over what the project's sessions taught, under a budget of a percent of their
//! tokens. It has no shell and no web, writes only `.cdeck/` (or its stand-in) and the memory
//! folder, and logs each thing it did and why, so a change can be taken back.

pub mod learn;
pub mod look;
mod run;
pub mod sort;
pub mod start;
pub mod write;

#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::harness::Live;
use crate::harness::seen::Seen;
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::native::boot::Places;
use crate::native::boot::taught::Entry;
use crate::native::cancel::Cancel;
use crate::native::gate::{mark, trust};
use crate::native::model::Model;
use crate::native::undo;
use crate::session::block::{Block, say_all};
use crate::session::event::{
    Author, Body, Event, FORMAT, Fault, ListChange, Opened, Part, RunEnd, Stop, Was,
};
use crate::session::ids::{CallId, ItemId, RequestId, SessionId};
use crate::session::log::{self, LogError, Writer};
use crate::session::pile::Piles;
use write::{Note, Seat};

/// What the house is called as a session.
pub const HARNESS: &str = "house";
/// The daemon starts a run once the project's teams have been idle this long.
pub const IDLE_MS: u64 = 10 * 60 * 1000;
/// How long a question that the house left is shown.
const ASKED_MS: u64 = 14 * look::DAY;
/// How long a model's answer may be, in tokens.
const REPLY: u64 = 2000;
/// How long `remember` and `undo` wait for a run to let go of the log.
const WAIT: Duration = Duration::from_secs(5);
/// Sessions read at most, the ones written last.
const SESSIONS: usize = 50;
/// The person's instruction files. The house never writes them, nor sends them to a model.
const THEIRS: [&str; 4] = [
    "CLAUDE.md",
    "AGENTS.md",
    "CLAUDE.local.md",
    ".claude/CLAUDE.md",
];

/// A session's typed events, as the house reads them.
#[derive(Debug, Clone, PartialEq)]
pub struct Source {
    pub id: SessionId,
    pub events: Vec<Event>,
    /// What happened is read from another harness's record, which keeps no list of what was asked
    /// and proven.
    pub is_theirs: bool,
}

/// A model's answer for the house.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Answer {
    pub text: String,
    /// The tokens of the request and the answer, where the provider says.
    pub used: Option<u64>,
    /// The id the router's ledger knows the request by.
    pub request: Option<RequestId>,
}

/// What asks a model for the house. The request names a tier, never a model.
pub trait Mind: Send + Sync {
    fn answer(&self, body: &str) -> impl Future<Output = Result<Answer, String>> + Send;
}

/// For what code does alone, such as `/remember`: there is no model to ask.
impl Mind for () {
    fn answer(&self, _: &str) -> impl Future<Output = Result<Answer, String>> + Send {
        std::future::ready(Err("there is no model here".to_owned()))
    }
}

impl Mind for Model {
    async fn answer(&self, body: &str) -> Result<Answer, String> {
        let (item, request) = (ItemId::fresh(), RequestId::fresh());
        let (live, cancel) = (Live::default(), Cancel::default());
        let reply = self
            .ask(body.to_owned(), &item, &request, &live, &cancel)
            .await
            .map_err(|no| format!("{no:?}"))?;
        let text: Vec<&str> = reply
            .parts
            .iter()
            .filter_map(|part| match part {
                Part::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        if reply.stop != Stop::Done {
            return Err(format!("the reply ended as {:?}", reply.stop));
        }
        Ok(Answer {
            text: text.join("\n"),
            used: reply.served.used,
            request: Some(request),
        })
    }
}

/// The body of one request to the router: a tier, the house's words and the data.
#[must_use]
pub fn request(tier: &str, system: &str, user: &str) -> String {
    json!({
        "model": tier,
        "max_tokens": REPLY,
        "stream": true,
        "system": system,
        "messages": [{"role": "user", "content": [{"type": "text", "text": user}]}],
    })
    .to_string()
}

/// About how many tokens a text is.
fn tokens(text: &str) -> u64 {
    u64::try_from(text.len()).unwrap_or(u64::MAX) / 3
}

/// What a request can cost at most, in weighted tokens.
fn worst(body: &str) -> u64 {
    tokens(body).saturating_add(REPLY * 5)
}

/// What one run has: the model, the clock, the budget, and what is private here.
pub struct Rig<M: Mind> {
    pub mind: M,
    pub now_ms: u64,
    /// Weighted tokens this run may spend; 0 leaves the free steps.
    pub budget: u64,
    /// Whether the person agreed to what the project brings along.
    pub trusted: bool,
    pub machine: String,
    pub homes: Vec<PathBuf>,
    /// The person's names, as the login and git give them.
    pub names: Vec<String>,
    /// The names of the person's other projects.
    pub projects: Vec<String>,
    /// Where a command is looked for.
    pub path: Vec<PathBuf>,
}

/// A change the house made, as `/house` lists it and [`House::undo`] takes back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    /// The id of the call that logged it.
    pub id: String,
    pub what: String,
    pub files: Vec<String>,
    pub undone: bool,
}

/// One run's outcome.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Run {
    /// What it did and why, a line each.
    pub said: Vec<String>,
    pub changes: Vec<Change>,
    pub asked: usize,
    pub spent: u64,
}

pub struct House {
    pub places: Places,
    home: Home,
    id: SessionId,
}

fn fault(error: impl std::fmt::Display) -> Fault {
    Fault::new(error.to_string())
}

/// The note of an entry as its file has it.
fn note_of(entry: &Entry) -> Note {
    let text = std::fs::read_to_string(&entry.path).unwrap_or_default();
    Note::parse(&text, &entry.name)
}

fn body_mark(body: &str) -> String {
    mark([body.trim().as_bytes()])
}

fn told<'a>(events: &'a [Event], key: &str) -> impl DoubleEndedIterator<Item = &'a Value> {
    events.iter().filter_map(move |event| match &event.body {
        Body::Told { key: k, value, .. } if k == key => Some(value),
        _ => None,
    })
}

fn words(value: &Value, key: &str) -> Vec<String> {
    let list = value.get(key).and_then(Value::as_array).into_iter();
    list.flatten()
        .filter_map(|v| v.as_str().map(str::to_owned))
        .collect()
}

fn pairs<T>(events: &[Event], key: &str, of: impl Fn(&Value) -> Option<T>) -> BTreeMap<String, T> {
    told(events, key)
        .next_back()
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter_map(|(k, v)| Some((k.clone(), of(v)?)))
        .collect()
}

/// The corrections that wait for their second time.
fn held_of(events: &[Event]) -> Vec<learn::Held> {
    told(events, "house.held")
        .filter_map(|v| {
            let text = v.get("text")?.as_str()?.to_owned();
            Some(learn::Held {
                id: v.get("id")?.as_str()?.to_owned(),
                words: look::words_of(&text),
                evidence: words(v, "evidence"),
                text,
            })
        })
        .collect()
}

/// What is left of the tokens that the person gave for sorting the notes, while that is not done.
/// A day later nobody waits for it any more.
fn sort_wanted(events: &[Event], now_ms: u64) -> Option<u64> {
    let is = |e: &Event, wanted: &str| matches!(&e.body, Body::Told { key, .. } if key == wanted);
    let at = events.iter().rposition(|e| is(e, "house.sort"))?;
    let after = events.get(at..)?;
    let since = after.first()?.at_ms;
    if now_ms.saturating_sub(since) > look::DAY || after.iter().any(|e| is(e, "house.sorted")) {
        return None;
    }
    let given = told(after, "house.sort").next()?.as_u64()?;
    let spent = told(after, "house.looked").filter_map(|v| v.get("spent")?.as_u64());
    Some(given.saturating_sub(spent.sum()))
}

/// The notes of the memory folder that were sorted out of its index.
fn sorted_out(events: &[Event]) -> BTreeSet<String> {
    told(events, "house.looked")
        .flat_map(|v| words(v, "out"))
        .collect()
}

fn kept_privately(why: &str, note: &Note) -> String {
    format!("kept privately ({why}): {}", note.name)
}

fn changes_in(events: &[Event]) -> Vec<Change> {
    let undone: BTreeSet<u64> = events
        .iter()
        .filter_map(|e| match &e.body {
            Body::Rewound { to, .. } => Some(*to),
            _ => None,
        })
        .collect();
    events
        .iter()
        .filter_map(|event| match &event.body {
            Body::Ran {
                call,
                shown,
                touched,
                ..
            } => Some(Change {
                id: call.0.clone(),
                what: say_all(shown),
                files: touched.iter().map(|t| t.path.clone()).collect(),
                undone: undone.contains(&event.seq),
            }),
            _ => None,
        })
        .collect()
}

/// The day of a moment, as a note's `since`.
#[must_use]
pub fn day(now_ms: u64) -> String {
    let iso = crate::model::time::iso(i64::try_from(now_ms).unwrap_or(i64::MAX));
    iso.chars().take(10).collect()
}

/// Weighted tokens of a ledger row: input 1, cache read 0.1, cache write 1.25, output 5.
#[must_use]
pub fn weighted(row: &Value) -> u64 {
    let n = |key: &str| {
        row.get("usage")
            .and_then(|u| u.get(key))
            .and_then(Value::as_u64)
            .unwrap_or(0)
    };
    n("input") + n("cacheRead") / 10 + n("cacheCreation") * 5 / 4 + n("output") * 5
}

/// The ids under which the ledger knows what these events' replies cost.
#[must_use]
pub fn requests_of<'a>(events: impl IntoIterator<Item = &'a Event>) -> BTreeSet<String> {
    events
        .into_iter()
        .filter_map(|e| match &e.body {
            Body::Replied { request, .. } => request.as_ref().map(|r| r.0.clone()),
            _ => None,
        })
        .collect()
}

fn is_of(row: &Value, requests: &BTreeSet<String>) -> bool {
    let id = row.get("request").and_then(Value::as_str);
    id.is_some_and(|id| requests.contains(id))
}

/// The budget of a run: `percent` of what these requests of the project's sessions used since
/// `since_ms`. What was not spent is not saved up once all has been read.
#[must_use]
pub fn budget_of(rows: &[Value], requests: &BTreeSet<String>, since_ms: u64, percent: u64) -> u64 {
    let used: u64 = rows
        .iter()
        .filter(|r| r.get("at").and_then(Value::as_u64).unwrap_or(0) > since_ms)
        .filter(|r| is_of(r, requests))
        .map(weighted)
        .sum();
    used.saturating_mul(percent) / 100
}

/// The logs of the sessions that worked in this project, the ones written last, with what another
/// harness's record holds in its place and without what calls showed: that teaches nothing.
#[must_use]
pub fn sources(home: &Home, root: &Path, env: &Env) -> Vec<Source> {
    let Ok(dirs) = std::fs::read_dir(home.sessions()) else {
        return vec![];
    };
    let mut found: Vec<(std::time::SystemTime, Opened)> = dirs
        .flatten()
        .filter_map(|dir| {
            let (opened, _) = log::ends(&dir.path(), 1).ok()?;
            let at = std::fs::metadata(dir.path().join("log.jsonl")).ok()?;
            (opened.harness != HARNESS && opened.cwd.starts_with(root))
                .then_some((at.modified().ok()?, opened))
        })
        .collect();
    found.sort_by_key(|(at, _)| std::cmp::Reverse(*at));
    found
        .into_iter()
        .take(SESSIONS)
        .filter_map(|(_, opened)| {
            let id = opened.id.clone();
            let mut events = log::read(home, &id, 0)
                .map_err(|error| tracing::warn!(%error, "the house passes a log over"))
                .ok()?;
            let mut seen = Seen::of(opened, home.clone(), env.clone());
            let mut is_theirs = false;
            for event in &mut events {
                if matches!(event.body, Body::Seen { .. }) {
                    is_theirs = true;
                    *event = seen.event(event.clone());
                }
                if let Body::Ran { shown, .. } = &mut event.body {
                    shown.clear();
                }
            }
            Some(Source {
                id,
                events,
                is_theirs,
            })
        })
        .collect()
}

impl House {
    #[must_use]
    pub fn new(places: Places, home: Home) -> Self {
        let id = Self::id_of(&places.root);
        Self { places, home, id }
    }

    /// The house's session for a project: one per root, so its lock allows one run.
    #[must_use]
    pub fn id_of(root: &Path) -> SessionId {
        SessionId(format!(
            "house-{}",
            mark([root.as_os_str().as_encoded_bytes()])
        ))
    }

    #[must_use]
    pub const fn id(&self) -> &SessionId {
        &self.id
    }

    /// Where its notes live for this project.
    #[must_use]
    pub fn seat(&self) -> Seat {
        Seat::of(&self.places)
    }

    #[must_use]
    pub fn opened(&self) -> Opened {
        Opened {
            format: FORMAT,
            version: env!("CARGO_PKG_VERSION").to_owned(),
            id: self.id.clone(),
            parent: None,
            root: self.id.clone(),
            moved_from: None,
            machine: gethostname::gethostname().to_string_lossy().into_owned(),
            cwd: self.places.root.clone(),
            harness: HARNESS.to_owned(),
            profile: None,
            tier: None,
            image: None,
        }
    }

    /// Take the house's lock: one at a time. With `wait`, a note or an undo waits for a run.
    fn open(&self, wait: bool) -> Result<Writer, Fault> {
        let until = Instant::now() + WAIT;
        loop {
            let got = match Writer::resume(&self.home, &self.id) {
                Err(LogError::Missing(_)) => Writer::open(&self.home, self.opened()),
                got => got,
            };
            match got {
                Ok(writer) => return Ok(writer),
                Err(LogError::Held { .. }) if wait && Instant::now() < until => {
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err(LogError::Held { pid, .. }) => {
                    return Err(Fault::new(format!(
                        "the house is at work on this project (process {pid})"
                    ))
                    .with_next("It ends by itself; try again then."));
                }
                Err(error) => return Err(fault(error)),
            }
        }
    }

    fn private<'a, M: Mind>(
        rig: &Rig<M>,
        events: impl IntoIterator<Item = &'a Event>,
        more: Option<&str>,
    ) -> write::Private {
        let said = events.into_iter().filter_map(|event| match &event.body {
            Body::Said {
                by: Author::Owner { .. },
                content,
                ..
            } => Some(say_all(content)),
            _ => None,
        });
        let said = said.chain(more.map(str::to_owned));
        write::Private::new(&rig.names, &rig.homes, &rig.machine, &rig.projects, said)
    }

    /// `/remember <text>`: step 4 alone, under the house's lock, before the turn ends. What says
    /// how to work becomes a rule and the rest a fact. A run that holds the lock for longer than
    /// the wait does not lose the note: it is written, and only its line in the log is missing.
    pub fn remember<M: Mind>(&self, text: &str, rig: &Rig<M>) -> Result<Change, Fault> {
        let text = text.trim();
        if text.is_empty() {
            return Err(fault("There is nothing to remember: say /remember <text>."));
        }
        let writer = self.open(true);
        let piles = Piles::of(&log::dir_of(&self.home, &self.id).map_err(fault)?);
        let mut note = learn::plain_note(text, None);
        note.since = day(rig.now_ms);
        let private = Self::private(rig, [], Some(text));
        let (what, touched) = if let Some(why) = private.refuses(&note.render()) {
            let memory = self.places.memory();
            let touched = write::to_memory(&memory, &note, why, &piles).map_err(fault)?;
            (kept_privately(why, &note), touched)
        } else {
            let is_rule = !learn::standing_in(text).is_empty();
            trust::is_ours(&self.places);
            let seat = self.seat();
            let folder = seat.folder().join(if is_rule { "rules" } else { "memory" });
            let (name, path) = write::free(&folder, &note);
            note.name = name;
            let one = write::put(&path, &note.render(), &piles, seat.root()).map_err(fault)?;
            (format!("added {}: {}", note.name, note.about), vec![one])
        };
        let mut change = Change {
            id: String::new(),
            what: what.clone(),
            files: touched.iter().map(|t| t.path.clone()).collect(),
            undone: false,
        };
        if let Ok(mut writer) = writer {
            change.id = format!("{}-1", writer.last() + 1);
            let ran = Body::Ran {
                call: CallId(change.id.clone()),
                how: RunEnd::Ok,
                shown: vec![Block::text(what)],
                full: None,
                touched,
            };
            writer.append(ran).map_err(fault)?;
        }
        Ok(change)
    }

    /// `/house sort`: the person's yes to going over a whole memory folder. The daemon starts it.
    pub fn want_sort<M: Mind>(&self, rig: &Rig<M>) -> Result<String, Fault> {
        let pile = sort::Pile::read(&self.places.memory(), &self.places.root, &rig.path);
        if pile.notes.is_empty() {
            return Err(fault("There are no notes in this project's memory folder."));
        }
        let tokens = pile.cost();
        let mut writer = self.open(true)?;
        writer
            .append(Body::Told {
                key: "house.sort".to_owned(),
                value: json!(tokens),
                text: String::new(),
                quoted: None,
            })
            .map_err(fault)?;
        Ok(format!(
            "{} notes are looked over next, for {tokens} weighted tokens at most. What goes loses \
             its line in the index and stays on disk; `house` lists it.",
            pile.notes.len()
        ))
    }

    /// A message of the person's: its standing sentences are remembered at once.
    pub fn heard<M: Mind>(&self, text: &str, rig: &Rig<M>) -> Result<Option<Change>, Fault> {
        let standing = learn::standing_in(text).join(". ");
        if standing.is_empty() {
            return Ok(None);
        }
        self.remember(&standing, rig).map(Some)
    }

    fn log_events(&self) -> Result<Vec<Event>, Fault> {
        match log::read(&self.home, &self.id, 0) {
            Ok(events) => Ok(events),
            Err(LogError::Missing(_)) => Ok(vec![]),
            Err(error) => Err(fault(error)),
        }
    }

    /// What the house changed, oldest first.
    pub fn changes(&self) -> Result<Vec<Change>, Fault> {
        Ok(changes_in(&self.log_events()?))
    }

    /// What the house left for the person to say in the last weeks, newest last.
    pub fn questions(&self, now_ms: u64) -> Result<Vec<String>, Fault> {
        let mut asked: Vec<String> = Vec::new();
        for event in self.log_events()? {
            if let Body::Listed {
                change:
                    ListChange::Add {
                        text,
                        question: true,
                    },
                ..
            } = event.body
                && now_ms.saturating_sub(event.at_ms) < ASKED_MS
            {
                asked.retain(|a| *a != text);
                asked.push(text);
            }
        }
        Ok(asked)
    }

    /// When a run last read all there was, for the budget.
    pub fn last_run_ms(&self) -> Result<u64, Fault> {
        let events = self.log_events()?;
        let last = events
            .iter()
            .rev()
            .find(|e| matches!(&e.body, Body::Told { key, .. } if key == "house.cursor"));
        Ok(last.map_or(0, |e| e.at_ms))
    }

    /// Take one change back; what it wrote or retired is left as it is from then on.
    pub fn undo(&self, id: &str) -> Result<Change, Fault> {
        let mut writer = self.open(true)?;
        let events = writer.read().map_err(fault)?;
        let found = events
            .iter()
            .enumerate()
            .find(|(_, e)| matches!(&e.body, Body::Ran { call, .. } if call.0 == id));
        let Some((at, event)) = found else {
            return Err(fault(format!(
                "There is no change {id} of this house; /house lists them."
            )));
        };
        if events
            .iter()
            .any(|e| matches!(&e.body, Body::Rewound { to, .. } if *to == event.seq))
        {
            return Err(fault("That change is undone already."));
        }
        let piles = writer.piles();
        let seat = self.seat();
        let back = undo::back(
            undo::changes([event], &piles).collect(),
            seat.root(),
            &piles,
        );
        if back.touched.is_empty() && !back.left.is_empty() {
            return Err(fault(format!("Not undone: {}.", back.left.join("; "))));
        }
        let mut marks = Vec::new();
        if let Body::Ran { touched, .. } = &event.body {
            for one in touched {
                for was in [&one.before, &one.after] {
                    if let Was::Kept(pile) = was
                        && let Ok(text) = piles.text(pile)
                    {
                        marks.push(body_mark(&Note::parse(&text, "").body));
                    }
                }
            }
        }
        let evidence = events.get(at + 1).map_or_else(Vec::new, |e| {
            let learned = told(std::slice::from_ref(e), "house.learned").next();
            learned.map_or_else(Vec::new, |v| words(v, "evidence"))
        });
        let rewound = Body::Rewound {
            to: event.seq,
            touched: back.touched,
            left: back.left.clone(),
        };
        writer.append(rewound).map_err(fault)?;
        let value = json!({ "change": id, "evidence": evidence, "marks": marks });
        writer
            .append(Body::Told {
                key: "house.undone".to_owned(),
                value,
                text: String::new(),
                quoted: None,
            })
            .map_err(fault)?;
        let left = if back.left.is_empty() {
            String::new()
        } else {
            format!("; not put back: {}", back.left.join("; "))
        };
        Ok(Change {
            id: id.to_owned(),
            what: format!("undone{left}"),
            files: vec![],
            undone: true,
        })
    }

    /// What the house cost this project since then, in weighted tokens, by the ledger's rows of
    /// its own requests.
    pub fn cost(&self, rows: &[Value], since_ms: u64) -> Result<u64, Fault> {
        Ok(budget_of(
            rows,
            &requests_of(&self.log_events()?),
            since_ms,
            100,
        ))
    }
}
