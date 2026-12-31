//! What this machine knows of the shared files: `~/.cdeck/fleet/files/known.json`.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::beside::Beside;
use super::decide::Agreed;
use super::list::List;
use crate::model::store::{Mark, Read, read_json, write_private};

/// What was in a file, as long as its mark is the same.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Seen {
    pub mark: Mark,
    pub sha: String,
    pub size: u64,
}

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Known {
    /// The fleet that this is about.
    pub fleet: String,
    /// The list with everything that this machine heard of.
    pub list: List,
    pub agreed: BTreeMap<String, Agreed>,
    pub seen: BTreeMap<String, Seen>,
    /// Versions that lost against another one and lie beside it.
    pub beside: Vec<Beside>,
    /// The files that came here from the fleet: they go when this machine leaves it.
    pub came: BTreeSet<String>,
}

fn file(at: &Path) -> PathBuf {
    at.join("known.json")
}

pub fn write(known: &Known, at: &Path) -> io::Result<()> {
    let text = serde_json::to_vec(known).map_err(io::Error::other)?;
    write_private(&file(at), &text)
}

impl Known {
    /// One that cannot be read is like none: what the fleet has counts.
    #[must_use]
    pub fn read(at: &Path) -> Self {
        let read = match read_json(&file(at)) {
            Read::Json(value) => serde_json::from_value(value).ok(),
            Read::Missing | Read::Unreadable(_) => None,
        };
        read.unwrap_or_default()
    }

    /// Nothing is agreed with `fleet` yet.
    pub fn begin(&mut self, fleet: &str) {
        *self = Self {
            fleet: fleet.to_owned(),
            seen: std::mem::take(&mut self.seen),
            beside: std::mem::take(&mut self.beside),
            ..Self::default()
        };
    }
}
