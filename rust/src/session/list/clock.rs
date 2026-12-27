//! Working time: how long the session's turns were open, without the hours that the machine slept
//! or was off. It is read from the events, so the same log always gives the same time. With it, what
//! an item took and when its time is over.

use serde::{Deserialize, Serialize};

use super::{Item, Moment, Notice, Owner, State};
use crate::session::event::{Body, Event};

/// The key of the fact that says for how many ms of a turn the machine or the worker was away.
pub const AWAY: &str = "away";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Clock {
    at_ms: u64,
    is_running: bool,
    total_ms: u64,
    /// Time that was counted before it was known that nobody was there.
    owed_ms: u64,
}

impl Clock {
    /// Count the time since the event before this one; whether the turn is open after it is said
    /// with [`Clock::runs`].
    pub(super) fn take(&mut self, event: &Event) {
        let passed = event.at_ms.saturating_sub(self.at_ms);
        let first = self.at_ms == 0;
        // The machine's clock may have been put back: no time has passed then.
        self.at_ms = self.at_ms.max(event.at_ms);
        if !self.is_running || first {
            return;
        }
        let away = match &event.body {
            Body::Told { key, value, .. } if key == AWAY => value.as_u64().unwrap_or_default(),
            _ => 0,
        };
        let less = self.owed_ms + away;
        self.owed_ms = less.saturating_sub(passed);
        self.total_ms += passed.saturating_sub(less);
    }

    pub(super) const fn runs(&mut self, is_running: bool) {
        self.is_running = is_running;
    }

    /// The working time between the last event and `now_ms`.
    #[must_use]
    pub const fn since(&self, now_ms: u64) -> u64 {
        if self.is_running {
            now_ms
                .saturating_sub(self.at_ms)
                .saturating_sub(self.owed_ms)
        } else {
            0
        }
    }

    #[must_use]
    pub const fn total_ms(&self) -> u64 {
        self.total_ms
    }

    #[must_use]
    pub const fn at_ms(&self) -> u64 {
        self.at_ms
    }

    #[must_use]
    pub const fn is_running(&self) -> bool {
        self.is_running
    }
}

impl<'a> Moment<'a> {
    /// All the working time that went into it.
    #[must_use]
    pub const fn spent_ms(&self, item: &Item) -> u64 {
        item.spent.at(self.total_ms)
    }

    /// That of the attempt that runs, or was last.
    #[must_use]
    pub const fn tried_ms(&self, item: &Item) -> u64 {
        self.spent_ms(item).saturating_sub(item.before_ms)
    }

    /// Since when it stands as it does.
    #[must_use]
    pub fn since_ms(&self, item: &Item) -> u64 {
        match item.notice {
            Some(Notice::Idle { since_ms }) => since_ms,
            _ if self.state(item) == State::TimedOut => {
                let over = self.tried_ms(item).saturating_sub(item.within_ms());
                self.now_ms.saturating_sub(over)
            }
            _ => item.stands.1,
        }
    }

    /// What of this session's own is over its time and was not said to be, with the time spent. It
    /// is said again when that has doubled.
    #[must_use]
    pub fn late(&self) -> Option<(&'a Item, u64)> {
        let (item, left) = self.limit()?;
        (left == 0).then(|| (item, self.tried_ms(item)))
    }

    /// When something changes by time alone: a limit is reached, or what was in the way is gone.
    #[must_use]
    pub fn due_ms(&self) -> Option<u64> {
        let limit = self.limit().filter(|_| self.list.clock.is_running());
        let limit = limit.map(|(_, left)| self.now_ms + left);
        let held = self.list.items.iter().filter(|item| item.is_open());
        let held = held.filter_map(|item| item.hold.as_ref()?.until_ms);
        held.filter(|until| *until > self.now_ms).chain(limit).min()
    }

    /// The item in hand, and the working time until its next limit.
    fn limit(&self) -> Option<(&'a Item, u64)> {
        let item = self.list.items.get(self.in_hand(&Owner::Here)?)?;
        let limit = match item.notice {
            Some(Notice::Late { spent_ms }) if spent_ms >= item.within_ms() => spent_ms * 2,
            _ => item.within_ms(),
        };
        Some((item, limit.saturating_sub(self.tried_ms(item))))
    }
}
