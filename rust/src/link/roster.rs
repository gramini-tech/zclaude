//! The machines of the fleet and their sessions as a main agent looks at them, read from the rows
//! that every deck shows.

use serde::Deserialize;
use serde_json::Value;

use super::facts::Gpu;
use crate::model::disk::Room;
use crate::session::event::Opened;
use crate::session::fleet::{self, Needs};

/// A machine; whatever it has not said is unknown.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub(crate) struct Machine {
    pub id: String,
    pub label: String,
    pub me: bool,
    pub up: bool,
    pub seen_ms: Option<i64>,
    pub note: Option<Note>,
    pub is: Is,
}

/// What the person says of a machine to whoever wants to use it.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub(crate) struct Note {
    pub text: String,
    /// Others use it too.
    pub shared: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub(crate) struct Is {
    pub api: Option<u32>,
    pub os: String,
    pub arch: String,
    pub cores: Option<u64>,
    pub load: Option<f64>,
    pub memory: Option<Room>,
    pub disk: Option<Room>,
    pub gpus: Vec<Gpu>,
    pub programs: Vec<String>,
    pub harnesses: Vec<String>,
    /// It has no battery: it is there by day and night.
    pub always_on: bool,
    /// How many more teams it takes at once.
    pub room: Option<u64>,
    pub teams: Vec<Session>,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct Session {
    pub opened: Opened,
    pub now: Now,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub(crate) struct Now {
    pub state: String,
    pub title: String,
    pub item: Option<String>,
    pub status: Option<String>,
    pub at_ms: i64,
}

impl Session {
    pub(crate) fn is_at_work(&self) -> bool {
        ["working", "waiting", "queued"].contains(&self.now.state.as_str())
    }

    /// What it asked for, for as long as it is at work.
    pub(crate) fn holds(&self) -> Option<&Needs> {
        let begun = self.opened.begun.as_ref().filter(|_| self.is_at_work());
        begun.map(|begun| &begun.needs)
    }
}

impl Is {
    /// The main agents there; a child is nobody's to write to but its lead's.
    pub(crate) fn mains(&self) -> impl Iterator<Item = &Session> {
        let teams = self.teams.iter();
        teams.filter(|session| session.opened.parent.is_none())
    }
}

impl Machine {
    pub(crate) fn name_of(&self, session: &Session) -> String {
        fleet::name_of(&self.label, session.opened.id.as_str())
    }
}

/// The machines of `all`, as `Links::machines` gives them. A row that cannot be read is left out: it
/// is of another version.
pub(crate) fn of(all: &Value) -> Vec<Machine> {
    let rows = all.get("machines").and_then(Value::as_array);
    let read = |row: &Value| match Machine::deserialize(row) {
        Ok(machine) => Some(machine),
        Err(error) => {
            tracing::warn!(%error, "a machine says something that this version cannot read");
            None
        }
    };
    rows.into_iter().flatten().filter_map(read).collect()
}
