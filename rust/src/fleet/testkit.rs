//! Fleets of stores in one process, as their daemons make them over a line.
// Its helpers unwrap by design: a broken fake should fail the test loudly.
#![allow(clippy::must_use_candidate, clippy::missing_panics_doc)]

use serde_json::json;

use super::entries::{Entries, Kind};
use super::store::{Sealed, Sent, Store};

/// Let the machine of `new` into the fleet of `leader`, as `cdeck fleet add` does; what it takes.
pub fn let_in(leader: &Store, new: &Store) -> Sealed {
    let fleet = leader.held().unwrap().head.fleet;
    let member = new.held().unwrap().entries.member(&new.keys.id).unwrap();
    let member = member.let_in_by(&leader.keys, &fleet).unwrap();
    let change = (Kind::Member.of(&*new.keys.id), Some(json!(member)));
    leader.change(|_| vec![change]).unwrap();
    leader.lead(1, Entries::default()).unwrap();
    leader.sealed().unwrap()
}

/// Bring what was changed at `other` to `leader`, and take what came of it.
pub fn exchange(leader: &Store, other: &Store) {
    let sent = other.held().unwrap().waiting;
    let me = leader.held().unwrap().entries.member(&leader.keys.id);
    let sealed = Store::sealed_for(&sent, &me.unwrap()).unwrap();
    let changed = leader.received(&sealed).unwrap();
    let made = leader.lead(1, changed).unwrap();
    let sent = Sent {
        entries: sent,
        made,
    };
    other.take_after(&leader.sealed().unwrap(), &sent).unwrap();
}
