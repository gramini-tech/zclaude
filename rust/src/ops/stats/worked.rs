//! What the logs say of the sessions that worked in a time.

use std::collections::BTreeMap;
use std::time::{Duration, SystemTime};

use super::{Waited, Waits};
use crate::model::paths::Home;
use crate::native::opinion::tally::{Report, Tally};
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
}

/// What the logs say of the sessions that did something in the time.
#[derive(Default)]
pub struct Worked {
    pub teams: BTreeMap<String, Team>,
    pub waited: Waited,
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
    /// Every session that was written to since then, or one and the children it started.
    pub fn read(home: &Home, since_ms: u64, only: Option<&SessionId>) -> Self {
        let mut ids = match only {
            Some(only) => vec![only.clone()],
            None => written_since(home, since_ms),
        };
        let mut out = Self::default();
        let mut tally = Tally::default();
        while let Some(id) = ids.pop() {
            let events = log::read(home, &id, 0).unwrap_or_default();
            let glance = Glance::of(live(&events));
            let Some(team) = Team::of(&glance).filter(|_| out.wants(&id, &glance, only)) else {
                continue;
            };
            if only.is_some() {
                // One that was taken back has cost something too.
                ids.extend(Glance::of(&events).children().keys().cloned());
            }
            let mut waits = Waits::default();
            // A session's first line says whose the others are.
            let counts =
                |event: &&Event| event.at_ms >= since_ms || matches!(event.body, Body::Opened(_));
            for event in events.iter().filter(counts) {
                waits.take(event);
                tally.take(event);
            }
            out.waited.add(waits.out());
            out.teams.insert(id.as_str().to_owned(), team);
        }
        out.rules = tally.out();
        out
    }

    /// Whether a session is still to be counted. A copy of a session names the children that worked
    /// for the first one: those are not its own.
    fn wants(&self, id: &SessionId, glance: &Glance, only: Option<&SessionId>) -> bool {
        let is_counted = |id: &SessionId| self.teams.contains_key(id.as_str());
        let parent = glance.opened().and_then(|opened| opened.parent.as_ref());
        let is_ours = only.is_none_or(|only| only == id) || parent.is_some_and(is_counted);
        is_ours && !is_counted(id)
    }
}

/// The sessions whose logs were written to since then.
fn written_since(home: &Home, since_ms: u64) -> Vec<SessionId> {
    let since = SystemTime::UNIX_EPOCH + Duration::from_millis(since_ms);
    let dirs = std::fs::read_dir(home.sessions());
    let ids = dirs.into_iter().flatten().flatten().filter_map(|dir| {
        let at = std::fs::metadata(dir.path().join(log::LOG)).ok()?;
        let id = dir.file_name().into_string().ok()?;
        (at.modified().ok()? >= since).then(|| SessionId::from(id.as_str()))
    });
    ids.collect()
}
