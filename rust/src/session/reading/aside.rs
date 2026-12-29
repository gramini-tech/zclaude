//! What a session says of itself beside its work: how full its window is, and how many subagents of
//! its harness's own go on beside its turn.

use super::Glance;
use crate::session::event::Body;

/// The key of the fact that says how full the window is, in percent.
pub const ROOM: &str = "room";

/// The key of the fact that says how many subagents of a harness's own are at work beside its turn.
pub const HELPERS: &str = "helpers";

#[derive(Debug, Default)]
pub(super) struct Aside {
    pub(super) room: Option<u64>,
    helpers: u64,
}

impl Aside {
    pub(super) fn take(&mut self, body: &Body) {
        match body {
            Body::Window { .. } | Body::Folded { .. } => self.room = None,
            Body::Told { key, value, .. } if key == ROOM => self.room = value.as_u64(),
            Body::Told { key, value, .. } if key == HELPERS => {
                self.helpers = value.as_u64().unwrap_or(0);
            }
            _ => {}
        }
    }
}

impl Glance {
    /// How many subagents its harness has at work, which are no sessions.
    #[must_use]
    pub const fn helpers(&self) -> u64 {
        self.aside.helpers
    }

    /// How many work for it now.
    #[must_use]
    pub fn at_work(&self) -> usize {
        let children = self.children().values().filter(|child| child.at_work);
        children.count() + usize::try_from(self.aside.helpers).unwrap_or(usize::MAX)
    }
}
