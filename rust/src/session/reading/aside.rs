//! What a session says of itself beside its work: how full its window is, and how many subagents of
//! its harness's own go on beside its turn.

use super::Glance;
use crate::session::event::{Author, Body, Event};
use crate::session::ids::ItemId;

/// The key of the fact that says how full the window is, in percent.
pub const ROOM: &str = "room";

/// The key of the fact that says how many subagents of a harness's own are at work beside its turn.
pub const HELPERS: &str = "helpers";

#[derive(Debug, Default)]
pub(super) struct Aside {
    pub(super) room: Option<u64>,
    helpers: u64,
    /// What the harness said by itself and no turn has ended yet.
    own: Vec<ItemId>,
    /// The event in which another main agent asked for an answer last.
    peer_asked_at: u64,
}

impl Aside {
    pub(super) fn take(&mut self, event: &Event) {
        match &event.body {
            Body::Window { .. } | Body::Folded { .. } => self.room = None,
            Body::Told { key, value, .. } if key == ROOM => self.room = value.as_u64(),
            Body::Told { key, value, .. } if key == HELPERS => {
                self.helpers = value.as_u64().unwrap_or(0);
            }
            Body::Said { id, by, .. } if *by == Author::Harness => self.own.push(id.clone()),
            Body::Said {
                by: Author::Peer(peer),
                ..
            } if peer.reply => {
                self.peer_asked_at = event.seq;
            }
            _ => {}
        }
    }
}

impl Aside {
    /// Take from `open` what ends with a turn: `said`, and what the harness had said by itself. No
    /// person waits for an answer to that, and a turn that names it is not always written.
    pub(super) fn over(&mut self, said: &[ItemId], open: &mut Vec<ItemId>) {
        let own = std::mem::take(&mut self.own);
        open.retain(|id| !said.contains(id) && !own.contains(id));
    }
}

impl Glance {
    /// What it says of its work, with what it has added to that.
    #[must_use]
    pub fn account(&self) -> String {
        self.account.text()
    }

    /// How many subagents its harness has at work, which are no sessions.
    #[must_use]
    pub const fn helpers(&self) -> u64 {
        self.aside.helpers
    }

    /// The event in which another main agent asked for an answer last; 0: none did.
    #[must_use]
    pub const fn peer_asked_at(&self) -> u64 {
        self.aside.peer_asked_at
    }

    /// How many work for it now.
    #[must_use]
    pub fn at_work(&self) -> usize {
        let children = self.children().values().filter(|child| child.at_work);
        children.count() + usize::try_from(self.aside.helpers).unwrap_or(usize::MAX)
    }
}
