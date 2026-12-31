//! Whose folder of books it is, and since when.

use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::book;
use crate::model::store::{make_private_dir, there, write_json_atomic};
use crate::model::time::now_ms;

/// What is said of the whole folder.
const IS: &str = "is.json";

/// Of the folder: whose it is.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Is {
    /// When this machine began to have an inbox: what was said before stays in the logs.
    pub since: u64,
    fleet: String,
    /// The names that this machine has written under.
    mine: Vec<String>,
}

impl Is {
    /// Read that of `dir`, and make it that of machine `me` in `fleet`. What the machines of
    /// another fleet wrote is not for this one.
    pub fn of(dir: &Path, me: &str, fleet: &str) -> io::Result<Self> {
        make_private_dir(dir)?;
        let held = Self::held(dir)?;
        let is_of_another = held.is_of_another(fleet);
        let is = held.with(me, fleet);
        let gone = is_of_another.then(|| is.keeps_its_own(dir));
        gone.transpose()?;
        write_json_atomic(&dir.join(IS), &is, 0o600)?;
        Ok(is)
    }

    fn is_of_another(&self, fleet: &str) -> bool {
        self.fleet != fleet
    }

    fn with(mut self, me: &str, fleet: &str) -> Self {
        let is_new = !self.mine.iter().any(|name| name == me);
        self.mine.extend(is_new.then(|| me.to_owned()));
        fleet.clone_into(&mut self.fleet);
        self
    }

    /// What the folder says; one that says nothing is of no fleet yet.
    fn held(dir: &Path) -> io::Result<Self> {
        let begun = Self {
            since: now_ms().unsigned_abs(),
            ..Self::default()
        };
        let held = there(std::fs::read(dir.join(IS)))?;
        let held = held.map(|held| serde_json::from_slice(&held));
        Ok(held.transpose()?.unwrap_or(begun))
    }

    /// Take the books of the other machines out.
    fn keeps_its_own(&self, dir: &Path) -> io::Result<()> {
        let mut others = book::all(dir)?;
        others.retain(|writer| !self.mine.contains(&writer.machine));
        others.iter().try_for_each(|other| book::remove(dir, other))
    }
}
