//! The logins in the store, and how the one who needs a newer one gets it. One renews them for
//! this machine, its daemon, and [`super::claim`] says when it may; everybody else asks it here.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::mpsc::{SyncSender, sync_channel};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use serde_json::Value;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use super::entries::{Key, Login};
use super::store::{Store, Trouble, now};
use crate::model::paths::Home;
use crate::model::time::now_ms;

/// How long somebody waits for a newer login.
const WAIT: Duration = Duration::from_secs(45);

type Done<T> = Result<T, Trouble>;

/// The login at `key`, whether it still lets anybody in or not.
pub fn kept(home: &Home, key: &Key) -> Done<Option<Login>> {
    Ok(now(home)?.entries.get(key))
}

/// Keep `login` at `key`, unless a later one is there or somebody signed out since. Whether it was
/// taken.
pub fn keep(home: &Home, key: &Key, login: &Login) -> Done<bool> {
    let value = serde_json::to_value(login).ok();
    Store::of(home)?.change(|entries| {
        let is_taken = value.is_some() && entries.takes(key, login);
        Vec::from_iter(is_taken.then(|| (key.clone(), value)))
    })
}

/// What a new sign-in gave.
#[derive(Debug, Clone, PartialEq)]
pub struct Signed {
    pub grant: Value,
    /// When its token ends ([`super::entries::NEVER`]).
    pub until_ms: i64,
    /// The file for its first renewal, where there is one already.
    pub claim: Option<String>,
}

/// Keep what a new sign-in gave: it goes before everything that is at `key`.
pub fn sign_in(home: &Home, key: &Key, signed: Signed) -> Done<()> {
    let from_ms = now_ms();
    let put = Store::of(home)?.change(|entries| {
        let login = Login {
            grant: signed.grant,
            until_ms: signed.until_ms,
            from_ms,
            sign_in: entries.time_at(key, from_ms),
            renewed: 0,
            claim: signed.claim,
            came_by: None,
            ended: None,
        };
        let login = serde_json::to_value(login).ok();
        Vec::from_iter(login.map(|login| (key.clone(), Some(login))))
    });
    put.map(|_| ())
}

/// Somebody needs a login that is newer than the one at `key`.
#[derive(Debug)]
pub struct Wanted {
    pub key: Key,
    pub held: Login,
    /// Told when it was tried.
    pub done: SyncSender<()>,
}

/// The daemons of this process, by their home: one, except in tests.
static RENEWERS: Mutex<BTreeMap<PathBuf, UnboundedSender<Wanted>>> = Mutex::new(BTreeMap::new());

/// Be the one who renews the logins of `home`.
#[must_use]
pub fn renews(home: &Home) -> UnboundedReceiver<Wanted> {
    let (ask, asked) = unbounded_channel();
    let mut all = RENEWERS.lock().unwrap_or_else(PoisonError::into_inner);
    all.insert(home.root().to_owned(), ask);
    asked
}

/// A later login than `held` at `key`; `None` where there is none for now. Blocks.
#[must_use]
pub fn newer(home: &Home, key: &Key, held: &Login) -> Option<Login> {
    let later = || {
        let kept = kept(home, key).ok().flatten();
        kept.filter(|kept| kept.is_after(held) || kept.ended != held.ended)
    };
    if let Some(later) = later() {
        return Some(later);
    }
    let all = RENEWERS.lock().unwrap_or_else(PoisonError::into_inner);
    let renewer = all.get(home.root()).cloned()?;
    drop(all);
    let (done, is_done) = sync_channel(1);
    let (key, held) = (key.clone(), held.clone());
    renewer.send(Wanted { key, held, done }).ok()?;
    is_done.recv_timeout(WAIT).ok()?;
    later()
}
