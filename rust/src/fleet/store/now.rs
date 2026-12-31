//! The store for whoever only reads it, as each request does: opened again when one of its files is
//! another one, and else as it was read last.

use std::collections::BTreeMap;
use std::fs::Metadata;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::SystemTime;

use serde_json::Value;

use super::{Done, Held, STORE, Store, WAITING};
use crate::fleet::entries::Key;
use crate::model::paths::Home;

/// Tells a file from the one that took its place.
type File = Option<(SystemTime, u64, u64)>;

/// What was read last from each store, and its files then.
type Last = BTreeMap<PathBuf, ([File; 2], Arc<Held>)>;

static LAST: Mutex<Last> = Mutex::new(BTreeMap::new());

#[cfg(unix)]
fn number(of: &Metadata) -> u64 {
    std::os::unix::fs::MetadataExt::ino(of)
}

#[cfg(not(unix))]
const fn number(_: &Metadata) -> u64 {
    0
}

/// What tells whether the store is another than before.
#[must_use]
pub fn stamp(home: &Home) -> [File; 2] {
    [STORE, WAITING].map(|name| {
        let is = std::fs::metadata(home.fleet().join(name)).ok()?;
        Some((is.modified().ok()?, is.len(), number(&is)))
    })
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
