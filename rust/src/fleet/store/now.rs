//! The store for whoever only reads it, as each request does: opened again when one of its files is
//! another one, and else as it was read last.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use serde_json::Value;

use super::{Done, Held, STORE, Store, WAITING};
use crate::fleet::entries::Key;
use crate::model::paths::Home;
use crate::model::store::{Mark, mark};

/// What was read last from each store, and its files then.
type Last = BTreeMap<PathBuf, ([Mark; 2], Arc<Held>)>;

static LAST: Mutex<Last> = Mutex::new(BTreeMap::new());

/// What tells whether the store is another than before.
#[must_use]
pub fn stamp(home: &Home) -> [Mark; 2] {
    [STORE, WAITING].map(|name| mark(&home.fleet().join(name)))
}

/// What the store holds now.
pub fn now(home: &Home) -> Done<Arc<Held>> {
    let last = || LAST.lock().unwrap_or_else(PoisonError::into_inner);
    // Before it is read: what changes meanwhile is seen the next time.
    let stamp = stamp(home);
    if let Some((then, held)) = last().get(&home.fleet())
        && *then == stamp
    {
        return Ok(Arc::clone(held));
    }
    let held = Arc::new(Store::of(home)?.held()?);
    last().insert(home.fleet(), (stamp, Arc::clone(&held)));
    Ok(held)
}

/// Write `value` at `key`, or delete it.
pub fn put(home: &Home, key: Key, value: Option<Value>) -> Done<bool> {
    Store::of(home)?.change(|_| vec![(key, value)])
}
