//! This machine's copy of what the fleet has in common: `~/.cdeck/fleet/store.age`, sealed to every
//! machine, as the leader wrote it, and `store.sig`, which says who that was. What was changed
//! here and is not with the leader yet waits in `waiting.age`. Every program of cdeck on this
//! machine reads and changes it the same way; only the leader's daemon makes a new version.
//!
//! The store opens without cdeck: `age -d -i ~/.cdeck/keys/private ~/.cdeck/fleet/store.age`.

mod files;
mod now;
mod picked;
mod versions;

pub use versions::Sent;

pub use now::{now, put, stamp};

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use prost::Message as _;
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::age::{self, Shut};
use super::entries::{Entries, Key, Kind};
use super::keys::{Keys, NoKey, Public};
use super::members::Member;
use crate::model::cipher;
use crate::model::lock::{Lock, LockError, Policy};
use crate::model::paths::{Home, hex};
use crate::wire::made::Head;

const STORE: &str = "store.age";
const SIGNED: &str = "store.sig";
/// Written before a new store takes its place: a program that ends in between leaves this one.
const NEXT: &str = "next.sig";
const WAITING: &str = "waiting.age";

/// Why the store was not read or changed.
#[derive(Debug, thiserror::Error)]
pub enum Trouble {
    #[error(transparent)]
    Key(#[from] NoKey),
    #[error(transparent)]
    Busy(#[from] LockError),
    #[error("{0}: {1}")]
    File(&'static str, io::Error),
    #[error("{0} does not open: {1}")]
    Shut(&'static str, Shut),
    #[error("{0} is damaged")]
    Damaged(&'static str),
    #[error("it is not from a machine of this fleet")]
    Stranger,
}

type Done<T> = Result<T, Trouble>;

/// A version of the store as it travels.
#[derive(Debug, Clone, PartialEq)]
pub struct Sealed {
    pub head: Head,
    pub file: Vec<u8>,
}

/// What this machine knows now.
#[derive(Debug, Clone, PartialEq)]
pub struct Held {
    pub head: Head,
    /// The store, with what waits here in it.
    pub entries: Entries,
    /// What the leader does not have yet.
    pub waiting: Entries,
}

/// Which of two versions is newer.
#[must_use]
pub const fn version(head: &Head) -> (u64, u64) {
    (head.term, head.version)
}

fn remove(file: &Path) -> io::Result<()> {
    match fs::remove_file(file) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// Remove what is in the folder `at`, the store last: until it is gone, this machine is where it was.
pub(super) fn clear(at: &Path) -> io::Result<()> {
    let files = [WAITING, NEXT, SIGNED, STORE];
    files.iter().try_for_each(|name| remove(&at.join(name)))
}

fn signed_text(head: &Head) -> Vec<u8> {
    let bare = Head {
        signature: Vec::new().into(),
        ..head.clone()
    };
    bare.encode_to_vec()
}

fn is_signed(head: &Head, by: Option<Public>) -> bool {
    by.is_some_and(|key| key.signed(&signed_text(head), &head.signature))
}

fn seal(keys: &Keys, mut head: Head, entries: &Entries) -> Done<Sealed> {
    let members = entries.members();
    let of_members = members.iter().filter_map(|(_, m)| m.recipient());
    let of_words = entries.recovery().and_then(|recovery| recovery.recipient());
    let to: Vec<_> = of_members.chain(of_words).collect();
    let plain = serde_json::to_vec(entries).map_err(|e| Trouble::File(STORE, e.into()))?;
    let file = age::seal(&plain, &to).ok_or(NoKey::Random)?;
    head.sha256 = Sha256::digest(&file).to_vec().into();
    head.signer.clone_from(&keys.id);
    head.signature = keys.sign(&signed_text(&head)).into();
    Ok(Sealed { head, file })
}

impl Trouble {
    /// The command that repairs it.
    #[must_use]
    pub fn cure(&self) -> Option<String> {
        match self {
            Self::Key(no_key) => no_key.cure(),
            _ => None,
        }
    }
}

/// This machine's copy, and its keys.
#[derive(Clone)]
pub struct Store {
    at: PathBuf,
    pub keys: Keys,
}

impl Store {
    /// The store of `home`. Where there is none, this machine is a fleet of its own.
    pub fn of(home: &Home) -> Done<Self> {
        let store = Self {
            at: home.fleet(),
            keys: Keys::of(home)?,
        };
        store.begin(&crate::model::router_state::hostname())?;
        Ok(store)
    }

    fn lock(&self) -> Done<Lock> {
        Ok(Lock::acquire(&self.at.join("lock"), Policy::STORE)?)
    }

    /// Where there is no store: a new fleet with this machine in it.
    fn begin(&self, name: &str) -> Done<()> {
        let is_there = || self.at.join(STORE).exists();
        if is_there() {
            return Ok(());
        }
        let _held = self.lock()?;
        if is_there() { Ok(()) } else { self.found(name) }
    }

    fn found(&self, name: &str) -> Done<()> {
        let now = crate::model::time::now_ms();
        let me = Member::first(&self.keys, crate::model::router_state::hostname(), now);
        let mut entries = Entries::default();
        entries.put(Kind::Name.alone(), Some(name.into()), &self.keys.id, now);
        let me = serde_json::to_value(me).ok();
        entries.put(Kind::Member.of(&*self.keys.id), me, &self.keys.id, now);
        let head = Head {
            fleet: hex(&cipher::random::<16>().map_err(|_| NoKey::Random)?),
            name: name.to_owned(),
            ..Head::default()
        };
        self.write(&seal(&self.keys, head, &entries)?)
    }

    pub fn held(&self) -> Done<Held> {
        let Sealed { head, file } = self.sealed()?;
        let waiting = self.waiting()?;
        let mut entries = self.open(STORE, &file)?;
        entries.merge(waiting.clone());
        Ok(Held {
            head,
            entries,
            waiting,
        })
    }

    /// Change what `changes` makes of what is there: new values, or `None` to delete. It counts
    /// here at once, and waits for the leader.
    pub fn change(
        &self,
        changes: impl FnOnce(&Entries) -> Vec<(Key, Option<Value>)>,
    ) -> Done<bool> {
        let _held = self.lock()?;
        let Held {
            entries,
            mut waiting,
            ..
        } = self.held()?;
        let mut now = entries;
        let before = waiting.clone();
        let is_other = |(key, value): &(Key, Option<Value>)| now.get::<Value>(key) != *value;
        let changes: Vec<_> = changes(&now).into_iter().filter(is_other).collect();
        for (key, value) in changes {
            now.put(
                key.clone(),
                value,
                &self.keys.id,
                crate::model::time::now_ms(),
            );
            waiting.0.extend(now.0.get(&key).map(|e| (key, e.clone())));
        }
        if waiting == before {
            return Ok(false);
        }
        self.wait(&waiting).map(|()| true)
    }

    /// Leave the fleet: a new one, with this machine alone in it. Its key goes too, which the
    /// others never take again.
    pub fn leave(self, home: &Home) -> Done<Self> {
        {
            let _held = self.lock()?;
            clear(&self.at).map_err(|e| Trouble::File(STORE, e))?;
            let private = home.keys().join("private");
            remove(&private).map_err(|e| Trouble::File("the private key", e))?;
        }
        Self::of(home)
    }
}

#[cfg(test)]
#[path = "store_tests.rs"]
mod tests;
