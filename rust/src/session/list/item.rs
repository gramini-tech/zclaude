//! One entry of the list: what was said of it, and the two clocks that it has.

use std::borrow::Cow;

use serde::{Deserialize, Serialize};

use super::change::{Added, Changed, Failure, Hold, How, ListChange, Notice, Rank, Stage};
use super::place::Spot;
use super::{Status, WITHIN_MIN};
use crate::session::event::{Author, Event, Level, Listed};
use crate::session::ids::{CallId, ItemId, SessionId};

/// A clock of one item: it runs with the session's while it is on.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tally {
    sum_ms: u64,
    /// What the session's clock showed when it was turned on.
    from_ms: Option<u64>,
}

impl Tally {
    pub(super) const fn of(sum_ms: u64) -> Self {
        Self {
            sum_ms,
            from_ms: None,
        }
    }

    /// With the session's clock at `total_ms`.
    pub(super) const fn at(self, total_ms: u64) -> u64 {
        match self.from_ms {
            Some(from) => self.sum_ms + total_ms.saturating_sub(from),
            None => self.sum_ms,
        }
    }

    pub(super) const fn turn(&mut self, is_on: bool, total_ms: u64) {
        if is_on != self.from_ms.is_some() {
            *self = Self {
                sum_ms: self.at(total_ms),
                from_ms: if is_on { Some(total_ms) } else { None },
            };
        }
    }
}

/// Whose list an item is on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Owner {
    Here,
    Child(SessionId),
    /// Of a child: another one's, or the lead's, which it only waits for.
    Team,
}

/// An entry of the list, with what was said of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Item {
    pub id: ItemId,
    pub owner: Owner,
    pub add: Added,
    /// Who put it there; `None` where the list's own session did.
    pub by: Option<Author>,
    pub stage: Stage,
    pub added_ms: u64,
    pub(super) spot: Spot,
    pub hold: Option<Hold>,
    /// What whoever works on it has said last of how far it is.
    pub status: Option<Status>,
    pub evidence: Option<(CallId, Level)>,
    /// How it was verified, or found not to be done.
    pub seen: Option<(How, String)>,
    pub failure: Option<Failure>,
    /// Why it was cancelled, or to whom it went.
    pub end: Option<String>,
    /// How often work on it was begun.
    pub tries: u32,
    /// Which attempt this is: another one follows when what was made is found wanting.
    pub attempt: u32,
    /// How often whoever works on it was given more time and effort.
    pub raises: u32,
    /// Somebody has looked at what was made and found it wanting, and nobody has begun anew.
    pub is_wanting: bool,
    pub notice: Option<Notice>,
    /// Whoever has it set its check: nobody who leads it had said how it is shown.
    pub(super) is_own_check: bool,
    /// Being urgent, it stops everybody and not only its owner.
    pub(super) is_for_all: bool,
    /// The event that put it on the list, and the one that brought it to its stage.
    pub added: u64,
    pub moved: u64,
    /// The one with which its last attempt began.
    pub begun: u64,
    /// The last event in which somebody other than this session said something of it.
    pub news: u64,
    pub(super) spent: Tally,
    /// Of that, before the attempt that runs or was last.
    pub(super) before_ms: u64,
    /// How long it could have been begun and was not.
    pub(super) waited: Tally,
    /// The word for how it stands, and since when.
    pub(super) stands: (Cow<'static, str>, u64),
}

impl Item {
    /// Whether something is still to be done in it.
    #[must_use]
    pub const fn is_open(&self) -> bool {
        !self.stage.is_over()
    }

    #[must_use]
    pub fn within_ms(&self) -> u64 {
        u64::from(self.add.within_min.unwrap_or(WITHIN_MIN)) * 60_000
    }

    #[must_use]
    pub fn text(&self) -> &str {
        &self.add.text
    }

    /// Whether everybody stops until it is done.
    #[must_use]
    pub fn is_urgent_for_all(&self) -> bool {
        self.is_for_all && self.add.rank == Rank::URGENT && self.is_open()
    }
}

/// The event, where somebody other than the session itself said this.
pub(super) fn news_of(event: &Event, listed: &Listed) -> u64 {
    if listed.by.is_some() { event.seq } else { 0 }
}

impl Item {
    /// As `listed` puts it on the list.
    pub(super) fn new(
        event: &Event,
        listed: &Listed,
        owner: Owner,
        add: &Added,
        is_for_all: bool,
    ) -> Self {
        Self {
            id: listed.item.clone(),
            is_for_all,
            owner,
            add: add.clone(),
            by: listed.by.clone(),
            stage: Stage::New,
            added_ms: event.at_ms,
            spot: Spot::added(event.at_ms),
            hold: None,
            status: None,
            evidence: None,
            seen: None,
            failure: None,
            end: None,
            tries: 0,
            attempt: 1,
            raises: 0,
            is_wanting: false,
            notice: None,
            is_own_check: false,
            added: event.seq,
            moved: event.seq,
            begun: event.seq,
            news: news_of(event, listed),
            spent: Tally::of(add.spent_ms),
            before_ms: add.spent_ms,
            waited: Tally::default(),
            stands: (Cow::Borrowed(""), event.at_ms),
        }
    }

    /// Its stage after `listed`; `None` where that has no effect. What another session says of its
    /// own is so: it was allowed there.
    pub(super) fn after(&self, listed: &Listed) -> Option<Stage> {
        if listed.heard.is_some() {
            return Some(listed.change.brings().unwrap_or(self.stage));
        }
        self.stage.after(&listed.change)
    }

    pub(super) fn apply(&mut self, change: &ListChange, is_from_above: bool) {
        match change {
            ListChange::Set(set) => self.set(set, is_from_above),
            ListChange::Done {
                evidence,
                level,
                frame,
            } => {
                self.evidence = Some((evidence.clone(), *level));
                self.add.frame = frame.clone().or_else(|| self.add.frame.take());
            }
            ListChange::Close { evidence, level } => {
                self.evidence = Some((evidence.clone(), *level));
            }
            ListChange::Verify { by, shown, .. } => self.seen = Some((by.clone(), shown.clone())),
            ListChange::Fail { why } => self.failure = Some(why.clone()),
            ListChange::Cancel { why: end } | ListChange::Give { to: end } => {
                self.end = Some(end.clone());
            }
            // From 0 on it moves again.
            ListChange::Noticed(Notice::Idle { since_ms: 0 }) => self.notice = None,
            ListChange::Noticed(notice) => self.notice = Some(*notice),
            ListChange::Add(_) | ListChange::Start | ListChange::Other(_) => {}
        }
    }

    /// Event `seq` has brought it to `stage`.
    pub(super) fn moves_to(&mut self, stage: Stage, seq: u64) {
        if stage == self.stage {
            return;
        }
        if self.stage == Stage::Errored {
            self.attempt = 1;
        }
        self.stage = stage;
        self.notice = None;
        self.moved = seq;
    }

    /// Whose check it has, and whether it was found wanting. That a check fails after later changes
    /// says nothing against what was made; a verdict does.
    pub(super) fn judge(&mut self, listed: &Listed) {
        if matches!(&listed.change, ListChange::Set(set) if set.check.is_some()) {
            self.is_own_check = listed.by.is_none();
        }
        if let ListChange::Verify { ok, .. } = &listed.change {
            self.is_wanting = !ok && listed.by != Some(Author::Harness);
        }
    }

    fn set(&mut self, set: &Changed, is_from_above: bool) {
        self.add.set(set);
        self.raises += u32::from(set.more.is_some());
        self.attempt = set.attempt.unwrap_or(self.attempt);
        self.is_wanting &= set.attempt.is_none();
        let hold = set.hold.clone();
        self.hold = hold.map_or_else(
            || self.hold.take(),
            |hold| Some(hold).filter(|hold| !hold.why.is_empty()),
        );
        // What it had risen to by waiting is behind it once somebody has decided anew.
        let (is_for_all, waited) = (self.is_for_all, self.waited);
        (self.is_for_all, self.waited) = set
            .rank
            .map_or((is_for_all, waited), |_| (is_from_above, Tally::default()));
    }
}
