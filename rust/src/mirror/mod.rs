//! One state on every machine of the fleet: its accounts, its routes, the account that sessions
//! start on. Each machine has them in files of its own, which its programs read and change; here
//! they and the fleet's store are made the same, whichever of them changed.
//!
//! | file | what is in it |
//! |---|---|
//! | [`here`] | what this machine has, as entries of the store |
//! | [`decide`] | which side counts |
//! | [`called`] | accounts that got another name |
//! | [`steps`] | taking from the store, and giving to it |
//! | [`take`] | writing what the store has into this machine's files |
//! | [`known`] | what both had when they last agreed |
//! | [`servers`] | the MCP servers, and what Claude Code has of them |

mod called;
mod decide;
mod here;
mod known;
mod servers;
mod steps;
mod take;

use std::collections::BTreeMap;

use serde_json::Value;

use crate::accounts::{before, change, support};
use crate::fleet::entries::{Entries, Key, Kind};
use crate::fleet::keys::Public;
use crate::fleet::store::{Sealed, Store, Trouble};
use crate::model::active;
use crate::model::api::Ctx;
use crate::model::env::Env;
use crate::model::lock::{Lock, Policy};
use crate::model::paths::Home;
use crate::model::store::{Mark, mark};
use decide::{Agreed, Step};
use here::{Folders, Here};
use known::Known;
use take::Later;

/// What this machine has in files of its own, and the store has too.
const MIRRORED: [Kind; 5] = [
    Kind::Profile,
    Kind::Pin,
    Kind::Router,
    Kind::Active,
    Kind::McpServer,
];

/// What came of making both the same.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Settled {
    /// Something of this machine is in the store now.
    pub gave: bool,
    /// What is in the way of the rest, for the person.
    pub hindered: Vec<String>,
    /// Something is for a folder or an account that is not here, or a window has to close first.
    pub waits: bool,
}

/// Tells whether this machine's files are others than before.
#[must_use]
pub fn stamp(home: &Home, env: &Env) -> impl PartialEq + Send + use<> {
    let files: [Mark; 3] =
        [home.registry(), home.route_table(), active::file(home)].map(|file| mark(&file));
    (files, servers::stamp(home, env))
}

/// Make this machine and its copy of the store the same.
///
/// # Errors
///
/// A file of either is not read or written; nothing was decided by a guess.
pub fn settle(ctx: &Ctx<'_>) -> Result<Settled, String> {
    let (store, _round) = begun(ctx.home).map_err(|why| why.to_string())?;
    let _alone = change::alone();
    let held = store.held().map_err(|why| why.to_string())?;
    let mut round = Round {
        ctx,
        folders: Folders::of(ctx.env),
        known: Known::read(ctx.home, &held.head.fleet),
        theirs: held.entries,
        settled: Settled::default(),
    };
    round.leave();
    servers::bring(ctx.home, ctx.env, &round.theirs);
    round.call_them_as_there()?;
    round.agree(&store)?;
    known::write(ctx.home, &round.known).map_err(|why| why.to_string())?;
    Ok(round.settled)
}

/// The store, and that no other program does the same meanwhile.
fn begun(home: &Home) -> Result<(Store, Lock), Trouble> {
    let store = Store::of(home)?;
    let lock = home.fleet().join("mirror.lock");
    Ok((store, Lock::acquire(&lock, Policy::MIRROR)?))
}

/// Become a machine of the fleet of `theirs`, as the machine `by` gave it. All that this machine
/// has goes into its own store first, and from there into the fleet's.
///
/// # Errors
///
/// What this machine has was not read, or the store is not one that it can take.
pub fn join(ctx: &Ctx<'_>, theirs: &Sealed, by: &Public) -> Result<(), String> {
    // Over ssh the system's secure store may be shut. The daemon did this when it began.
    if let Err(why) = before::take_over(ctx.home, ctx.env, &support::keychain()) {
        tracing::warn!(%why, "the keys of before do not come along yet");
    }
    settle(ctx)?;
    let store = Store::of(ctx.home).map_err(|why| why.to_string())?;
    let joined = store.join(theirs, by, Entries::brought_to);
    joined.map_err(|why| why.to_string())
}

struct Round<'a> {
    ctx: &'a Ctx<'a>,
    folders: Folders,
    known: Known,
    theirs: Entries,
    settled: Settled,
}

impl Round<'_> {
    /// What came from a fleet that this machine is not in any more goes.
    fn leave(&mut self) {
        let leaving = std::mem::take(&mut self.known.leaving);
        for name in leaving {
            if let Err(why) = take::remove(self.ctx, &name) {
                self.later(why);
                self.known.leaving.insert(name);
            }
        }
        for name in std::mem::take(&mut self.known.servers.leaving) {
            if let Err(why) = servers::take(self.ctx.home, &self.folders, &name, &Value::Null) {
                self.later(why);
                self.known.servers.leaving.insert(name);
            }
        }
    }

    fn later(&mut self, why: Later) {
        match why {
            Later::Waits => self.settled.waits = true,
            Later::Hindered(why) => self.settled.hindered.push(why),
        }
    }

    /// What the store has at `key`; `null`: deleted.
    fn there(&self, key: &Key) -> Option<Value> {
        let entry = self.theirs.0.get(key)?;
        let value = entry.value.as_ref().map(|value| value.0.clone());
        Some(value.unwrap_or_default())
    }

    fn read(&self) -> Result<Here, String> {
        Here::read(self.ctx.home, &self.folders, &self.theirs)
    }

    fn agree(&mut self, store: &Store) -> Result<(), String> {
        let here = self.read()?;
        let mut steps = self.steps(&here);
        let gives: BTreeMap<Key, Value> = steps
            .iter()
            .filter(|(_, step)| **step == Step::Give)
            .map(|(key, _)| (key.clone(), here.at(key).clone()))
            .collect();
        steps.retain(|key, step| *step != Step::Take || self.takes(key));
        let written = self.give(store, &gives)?;
        steps.retain(|key, step| *step != Step::Give || written.contains(key));
        // Read again: a file may not hold all of what was taken.
        let now = self.read()?;
        for (key, step) in steps {
            let there = self.there(&key).unwrap_or_default();
            let here = match step {
                Step::Take => taken(&key, &there, now.at(&key)),
                // What changed meanwhile the fleet does not know: that is for the next round.
                Step::Give | Step::Same => here.at(&key),
            };
            let here = here.clone();
            self.known.agreed.insert(key, Agreed { here, there });
        }
        self.remember_who();
        Ok(())
    }
}

/// What this machine has of an entry that it took: what is there `now`. An account that is gone again
/// was removed by somebody meanwhile, which the next round passes on.
fn taken<'a>(key: &Key, there: &'a Value, now: &'a Value) -> &'a Value {
    if key.kind == Kind::Profile && now.is_null() {
        there
    } else {
        now
    }
}

#[cfg(test)]
#[path = "mirror_tests.rs"]
mod tests;
