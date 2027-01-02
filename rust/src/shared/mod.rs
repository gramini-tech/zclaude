//! What a person gives Claude Code (settings, instructions, skills, hooks, the memory of their
//! projects), the same on every machine of the fleet. The files stay where Claude Code has them.
//! The store has the hash of one list that names each with the hash of what is in it; what is in
//! them goes from machine to machine.
//!
//! | file | what is in it |
//! |---|---|
//! | [`which`] | which files |
//! | [`travel`] | names and contents as every machine reads them, without a login |
//! | [`place`], [`scan`] | the folder of Claude Code: writing it, and what is in it now |
//! | [`list`] | the list, and how two of them become one |
//! | [`decide`] | what has to happen with a file |
//! | [`merge`] | one version made of two |
//! | [`beside`] | the version that lost |
//! | [`stock`] | contents by their hash |
//! | [`packs`] | all of it at Google |
//! | [`known`] | what this machine agreed on, and what came here from the fleet |
//! | [`steps`], [`give`], [`both`] | doing it |
//! | [`watch`] | that something was edited |

mod beside;
mod both;
mod decide;
mod give;
mod known;
mod list;
mod merge;
pub mod packs;
mod place;
mod scan;
mod steps;
mod stock;
mod travel;
mod watch;
mod which;

pub use beside::Beside;
pub use list::hash;
pub use stock::Stock;
pub use watch::watch;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use serde_json::json;

use crate::fleet::depot::SignIn;
use crate::fleet::entries::{Entries, Kind};
use crate::fleet::store::{Held, Store};
use crate::model::env::Env;
use crate::model::lock::{Lock, Policy};
use crate::model::paths::Home;
use decide::Agreed;
use known::Known;
use list::List;
use place::Place;
use scan::Here;
use steps::Round;

/// Something that this machine needs and does not have.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Want {
    pub sha: String,
    pub size: u64,
    /// The machine that has it for certain.
    pub by: String,
}

/// What came of making this machine and the fleet the same.
#[derive(Default)]
pub struct Settled {
    /// The list of the store is another one now.
    pub gave: bool,
    /// How many files were written or deleted here.
    pub took: usize,
    /// The list that the store names is not here: it is the one thing in `wants`.
    pub lacks_the_list: bool,
    /// What has to be fetched for the rest.
    pub wants: Vec<Want>,
    /// What is in the way, for the person.
    pub hindered: Vec<String>,
    /// Versions that lost against another one, for a person to look at.
    pub beside: Vec<Beside>,
    /// What this machine can give to others.
    pub stock: Option<Arc<Stock>>,
}

fn folder(home: &Home) -> PathBuf {
    home.fleet().join("files")
}

/// Whether anybody else has the files, or is to have them.
#[must_use]
pub fn is_in_common(entries: &Entries) -> bool {
    entries.members().len() > 1 || SignIn::of(entries).is_some()
}

/// The list that the store names, by its hash.
#[must_use]
pub fn named(entries: &Entries) -> Option<String> {
    entries.get(&Kind::Files.alone())
}

/// Which list counts beside this machine's own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Named {
    ByTheStore,
    /// No machine that is on has that one. This one, by its hash, is what Google has, or
    /// there is none; once a machine with the other comes back, they become one.
    Instead(Option<String>),
}

/// Make this machine's files and the fleet's the same, as far as the contents are at hand.
///
/// # Errors
///
/// The store or this machine's knowledge of the files is not read or written.
pub fn settle(home: &Home, env: &Env, list: &Named) -> Result<Settled, String> {
    let store = Store::of(home).map_err(|why| why.to_string())?;
    let held = store.held().map_err(|why| why.to_string())?;
    let shared = Shared {
        at: folder(home),
        me: store.keys.id.clone(),
        held,
    };
    let (mut settled, sha) = shared.settle(Place::of(home, env), list)?;
    if let Some(sha) = sha {
        let files = |_: &Entries| vec![(Kind::Files.alone(), Some(json!(sha)))];
        settled.gave = store.change(files).map_err(|why| why.to_string())?;
    }
    Ok(settled)
}

/// This machine's part of the shared files.
struct Shared {
    at: PathBuf,
    me: String,
    held: Held,
}

impl Shared {
    /// What came of it, and the list that the store is to name if it names another one.
    fn settle(&self, place: Place, list: &Named) -> Result<(Settled, Option<String>), String> {
        let lock = Lock::acquire(&self.at.join("lock"), Policy::MIRROR);
        let _alone = lock.map_err(|why| why.to_string())?;
        let before = Known::read(&self.at);
        let (known, hindered) = self.begun(before.clone(), &place);
        let (known, mut done) = self.agreed(place, known, list);
        done.hindered.extend(hindered);
        self.remember(&known, &before)?;
        let sha = self.is_to_name(&known, &done);
        Ok((done, sha))
    }

    /// Whatever came from another fleet goes first, but for what is in the way.
    fn begun(&self, mut known: Known, place: &Place) -> (Known, Vec<String>) {
        let mut hindered = Vec::new();
        if known.fleet != self.held.head.fleet {
            hindered = leave(place, &mut known);
            known.begin(&self.held.head.fleet);
        }
        (known, hindered)
    }

    fn remember(&self, known: &Known, before: &Known) -> Result<(), String> {
        if known == before {
            return Ok(());
        }
        let written = known::write(known, &self.at);
        written.map_err(|why| format!("the shared files: {why}"))
    }

    fn is_to_name(&self, known: &Known, done: &Settled) -> Option<String> {
        let is_whole = done.stock.is_some() && !done.lacks_the_list && !known.list.0.is_empty();
        let sha = is_whole.then(|| known.list.sealed().0)?;
        (named(&self.held.entries).as_ref() != Some(&sha)).then_some(sha)
    }

    /// Do what can be done now.
    fn agreed(&self, place: Place, mut known: Known, list: &Named) -> (Known, Settled) {
        let Some(place) = self.in_common(place) else {
            return (known, Settled::default());
        };
        let (here, stock) = self.now(place, &mut known);
        let Err(list) = self.hear(&mut known.list, &stock, list) else {
            return self.round(known, stock, here);
        };
        let settled = Settled {
            wants: vec![list],
            lacks_the_list: true,
            stock: Some(Arc::new(stock)),
            ..Settled::default()
        };
        (known, settled)
    }

    /// The folder, if there is one here that others have too.
    fn in_common(&self, place: Place) -> Option<Place> {
        let is_common = is_in_common(&self.held.entries) && place.root.is_dir();
        is_common.then_some(place)
    }

    /// What this machine has now.
    fn now(&self, place: Place, known: &mut Known) -> (Here, Stock) {
        let here = scan::scan(&place, std::mem::take(&mut known.seen));
        known.seen.clone_from(&here.seen);
        let stock = Stock::new(self.at.clone(), place, &here.files);
        (here, stock)
    }

    fn round(&self, mut known: Known, stock: Stock, here: Here) -> (Known, Settled) {
        forget_what_was_lost(&mut known.agreed, &here);
        Round::new(&self.held, &self.me, known, stock, here).run()
    }

    /// Take the list that counts beside `mine` into it.
    fn hear(&self, mine: &mut List, stock: &Stock, list: &Named) -> Result<(), Want> {
        if let Named::Instead(other) = list {
            let other = other.as_ref().and_then(|sha| stock.list(sha));
            mine.merge(other.unwrap_or_default());
            return Ok(());
        }
        let entries = &self.held.entries;
        let Some(sha) = named(entries).filter(|sha| *sha != mine.sealed().0) else {
            return Ok(());
        };
        let Some(theirs) = stock.list(&sha) else {
            let entry = entries.0.get(&Kind::Files.alone());
            let by = entry.map(|entry| entry.by.clone()).unwrap_or_default();
            return Err(Want { sha, size: 0, by });
        };
        mine.merge(theirs);
        Ok(())
    }
}

/// Nobody deletes all files or all settings: a machine that has none of them lost them, and gets
/// them again.
fn forget_what_was_lost(agreed: &mut BTreeMap<String, Agreed>, here: &Here) {
    if !here.has_settings {
        agreed.retain(|name, _| which::setting(name).is_none());
    }
    let had = agreed.iter().filter(|(_, agreed)| agreed.sha.is_some());
    let had: Vec<&String> = had.map(|(name, _)| name).collect();
    let is_gone = |name: &&String| here.knows(name) && !here.files.contains_key(*name);
    if had.len() > 1 && had.iter().all(is_gone) {
        agreed.clear();
    }
}

/// Remove what came from a fleet that this machine is not in any more, unless it was edited here.
fn leave(place: &Place, known: &mut Known) -> Vec<String> {
    let came = std::mem::take(&mut known.came);
    if came.is_empty() {
        return Vec::new();
    }
    let here = scan::scan(place, std::mem::take(&mut known.seen)).files;
    let is_as_it_came = |name: &&String| {
        let agreed = known
            .agreed
            .get(*name)
            .and_then(|agreed| agreed.sha.as_ref());
        here.get(*name)
            .is_some_and(|local| agreed == Some(&local.sha))
    };
    let removed = came.iter().filter(is_as_it_came).map(|name| {
        let done = place.remove(name);
        done.map_err(|why| format!("{name} came from the fleet and stays: {why}"))
    });
    removed.filter_map(Result::err).collect()
}

#[cfg(test)]
#[path = "shared_tests.rs"]
mod tests;
