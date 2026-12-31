//! What a round does with each entry.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

use super::decide::{Agreed, Step, step};
use super::here::Here;
use super::take::take;
use super::{MIRRORED, Round};
use crate::accounts::support;
use crate::fleet::entries::{Key, Kind};
use crate::fleet::store::Store;

/// Whether it is a server that this machine did not have when both last `agreed`. Its own stays its
/// own, also after another machine changed it.
fn is_a_new_server(key: &Key, agreed: Option<&Agreed>) -> bool {
    key.kind == Kind::McpServer && agreed.is_none_or(|agreed| agreed.here.is_null())
}

impl Round<'_> {
    /// What has to happen with each entry that is on either side.
    pub(super) fn steps(&self, here: &Here) -> BTreeMap<Key, Step> {
        let there = self.theirs.0.keys();
        let there = there.filter(|key| MIRRORED.contains(&key.kind));
        let all: BTreeSet<&Key> = there.chain(here.values.keys()).collect();
        let is_leaving =
            |key: &Key| key.kind == Kind::Profile && self.known.leaving.contains(&key.name);
        let all = all
            .into_iter()
            .filter(|key| here.knows(key) && !is_leaving(key));
        all.map(|key| {
            let agreed = self.known.agreed.get(key).filter(|_| !here.lost(key));
            let step = step(here.at(key), self.there(key).as_ref(), agreed);
            (key.clone(), step)
        })
        .collect()
    }

    /// Whether this machine has now what the store has at `key`.
    pub(super) fn takes(&mut self, key: &Key) -> bool {
        let value = self.there(key).unwrap_or_default();
        let is_new = || support::registry(self.ctx.home).get(&key.name).is_none();
        let comes = key.kind == Kind::Profile && !value.is_null() && is_new();
        if let Err(why) = take(self.ctx, &self.folders, key, &value) {
            self.later(why);
            return false;
        }
        let is_shared = self.theirs.members().len() > 1;
        if comes && is_shared {
            self.known.came.insert(key.name.clone());
        }
        if is_a_new_server(key, self.known.agreed.get(key)) && is_shared && !value.is_null() {
            self.known.servers.came.insert(key.name.clone());
        }
        true
    }

    /// Write `gives` into the store, except where it is another one than was looked at.
    pub(super) fn give(
        &mut self,
        store: &Store,
        gives: &BTreeMap<Key, Value>,
    ) -> Result<BTreeSet<Key>, String> {
        let mut written = BTreeSet::new();
        if gives.is_empty() {
            return Ok(written);
        }
        let seen = &self.theirs;
        let done = store.change(|now| {
            let is_as_seen = |key: &Key| now.0.get(key) == seen.0.get(key);
            let can = gives.iter().filter(|(key, _)| is_as_seen(key));
            let can = can.map(|(key, value)| (key.clone(), Some(value.clone())));
            let changes: Vec<_> = can.collect();
            written.extend(changes.iter().map(|(key, _)| key.clone()));
            let or_none = |value: Option<Value>| value.filter(|value| !value.is_null());
            let changes = changes.into_iter();
            changes.map(|(key, value)| (key, or_none(value))).collect()
        });
        self.settled.gave = done.map_err(|why| why.to_string())?;
        self.theirs = store.held().map_err(|why| why.to_string())?.entries;
        Ok(written)
    }
}
