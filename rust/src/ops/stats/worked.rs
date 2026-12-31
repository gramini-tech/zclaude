//! What the logs say of the sessions that worked in a time.

use std::collections::BTreeMap;

use serde_json::Value;

use super::among::{Among, Heard, Work, started_here};
use super::{Waited, Waits, word};
use crate::model::paths::Home;
use crate::native::opinion::tally::{Report, Tally};
use crate::router::ledger::team_of;
use crate::session::event::{Body, Event};
use crate::session::ids::SessionId;
use crate::session::log;
use crate::session::reading::{Glance, Reading as _, live};

/// A session as its log tells it.
#[derive(Debug, Default)]
pub struct Team {
    pub title: String,
    pub folder: String,
    pub is_child: bool,
    /// How its work stands, where another main agent started it.
    pub work: Option<Work>,
}

/// What the logs say of the sessions that did something in the time.
#[derive(Default)]
pub struct Worked {
    pub teams: BTreeMap<String, Team>,
    pub waited: Waited,
    pub heard: Heard,
    pub rules: Report,
}

impl Team {
    /// `None` for a log without its first line.
    fn of(glance: &Glance) -> Option<Self> {
        let opened = glance.opened()?;
        let folder = opened.cwd.file_name();
        Some(Self {
            title: glance.title().to_owned(),
            folder: folder.map_or_else(String::new, |f| f.to_string_lossy().into_owned()),
            is_child: opened.parent.is_some(),
            work: None,
        })
    }
}

impl Waited {
    fn add(&mut self, other: Self) {
        self.asks.extend(other.asks);
        self.turns.extend(other.turns);
        self.assumed += other.assumed;
        self.overturned += other.overturned;
    }
}

impl Worked {
    /// How the work stands that main agents handed to sessions here.
    pub fn works(&self) -> BTreeMap<Work, u64> {
        let mut works = BTreeMap::new();
        for work in self.teams.values().filter_map(|team| team.work) {
            *works.entry(work).or_default() += 1;
        }
        works
    }

    /// Every session that was written to since then, or one and all that it started.
    pub fn read(home: &Home, since_ms: u64, only: Option<&SessionId>) -> Self {
        let mut ids = match only {
            Some(only) => vec![only.clone()],
            None => written_since(home, since_ms),
        };
        let started = only.map(|_| started_here(home)).unwrap_or_default();
        let mut out = Self::default();
        let mut tally = Tally::default();
        while let Some(id) = ids.pop() {
            let events = log::read(home, &id, 0).unwrap_or_default();
            let glance = Glance::of(live(&events));
            let Some(mut team) = Team::of(&glance).filter(|_| out.wants(&id, &glance, only)) else {
                continue;
            };
            if only.is_some() {
                // One that was taken back has cost something too.
                ids.extend(Glance::of(&events).children().keys().cloned());
                ids.extend(started.get(&id).into_iter().flatten().cloned());
            }
            team.work = out.counts(&events, since_ms, &mut tally);
            out.teams.insert(id.as_str().to_owned(), team);
        }
        out.rules = tally.out();
        out
    }

    /// Add what `events` of one session say since then, and how its work stands if an agent started it.
    fn counts(&mut self, events: &[Event], since_ms: u64, tally: &mut Tally) -> Option<Work> {
        let (mut waits, mut among) = (Waits::default(), Among::default());
        // A session's first line says whose the others are.
        let counts =
            |event: &&Event| event.at_ms >= since_ms || matches!(event.body, Body::Opened(_));
        for event in events.iter().filter(counts) {
            waits.take(event);
            tally.take(event);
            among.take(event);
        }
        self.waited.add(waits.out());
        let (heard, work) = among.out();
        self.heard += heard;
        work
    }

    /// What a request was for.
    pub fn purpose(&self, row: &Value) -> String {
        if let Some(why) = word(row, "why") {
            return why.to_owned();
        }
        if row.get("commandCheck").is_some() {
            return "command check".to_owned();
        }
        if let Some(agent) = word(row, "agent") {
            return format!("subagent {agent}");
        }
        let team = team_of(row).and_then(|id| self.teams.get(id));
        match team {
            Some(team) if team.is_child => "children",
            Some(team) if team.work.is_some() => "sessions that an agent started",
            _ => "turns",
        }
        .to_owned()
    }

    /// Whether a session is still to be counted. A copy of a session names the children that worked
    /// for the first one: those are not its own.
    fn wants(&self, id: &SessionId, glance: &Glance, only: Option<&SessionId>) -> bool {
        let is_counted = |id: &SessionId| self.teams.contains_key(id.as_str());
        let by = glance.opened().and_then(|opened| {
            let starter = opened.begun.as_ref().map(|begun| &begun.by.session);
            opened.parent.as_ref().or(starter)
        });
        let is_ours = only.is_none_or(|only| only == id) || by.is_some_and(is_counted);
        is_ours && !is_counted(id)
    }
}

/// The sessions whose logs were written to since then.
fn written_since(home: &Home, since_ms: u64) -> Vec<SessionId> {
    let since = crate::model::time::in_files(i64::try_from(since_ms).unwrap_or(i64::MAX));
    let dirs = std::fs::read_dir(home.sessions());
    let ids = dirs.into_iter().flatten().flatten().filter_map(|dir| {
        let at = std::fs::metadata(dir.path().join(log::LOG)).ok()?;
        let id = dir.file_name().into_string().ok()?;
        (at.modified().ok()? >= since).then(|| SessionId::from(id.as_str()))
    });
    ids.collect()
}
