//! What this machine and the store last agreed on: `~/.cdeck/fleet/agreed.json`.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::decide::Agreed;
use crate::fleet::entries::Key;
use crate::model::paths::Home;
use crate::model::store::{Read, read_json, write_json_atomic};

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Known {
    /// The fleet that this is about.
    pub fleet: String,
    pub agreed: BTreeMap<Key, Agreed>,
    /// Who each account here is, where its record alone does not tell. The store may have another
    /// one under the same name when that is asked.
    pub who: BTreeMap<String, String>,
    /// The accounts that came here from the fleet: they go when this machine leaves it.
    pub came: BTreeSet<String>,
    /// Those of a fleet that this machine left, which a session still runs on.
    pub leaving: BTreeSet<String>,
    pub servers: Servers,
}

/// MCP servers by their names.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Servers {
    /// Those that came from the fleet, and those of one that this machine left.
    pub came: BTreeSet<String>,
    pub leaving: BTreeSet<String>,
}

fn file(home: &Home) -> PathBuf {
    home.fleet().join("agreed.json")
}

pub fn write(home: &Home, known: &Known) -> io::Result<()> {
    write_json_atomic(&file(home), known, 0o600)
}

impl Known {
    /// What is known about `fleet`. One that cannot be read is like none: what the store has counts.
    #[must_use]
    pub fn read(home: &Home, fleet: &str) -> Self {
        let read = match read_json(&file(home)) {
            Read::Json(value) => serde_json::from_value(value).ok(),
            Read::Missing | Read::Unreadable(_) => None,
        };
        let mut known: Self = read.unwrap_or_default();
        if known.fleet != fleet {
            fleet.clone_into(&mut known.fleet);
            known.agreed.clear();
            known.leaving.append(&mut known.came);
            known.servers.leaving.append(&mut known.servers.came);
        }
        known
    }

    /// Accounts were given other names here, each `(from, to)`.
    pub fn call_them(&mut self, names: &[(String, String)]) {
        let was = |name: &String| names.iter().find(|(from, _)| from == name);
        let now = |name: String| was(&name).map_or(name.clone(), |(_, to)| to.clone());
        let who = std::mem::take(&mut self.who).into_iter();
        self.who = who.map(|(name, who)| (now(name), who)).collect();
        self.came = std::mem::take(&mut self.came)
            .into_iter()
            .map(now)
            .collect();
    }
}
