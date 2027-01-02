//! What can be said of an item, one event each, and the stage that it is in after it.

use serde::{Deserialize, Serialize};

use super::Place;
use crate::model::effort::Effort;
use crate::model::kinds::Kind;
use crate::session::block::Unknown;
use crate::session::event::{Fault, Level};
use crate::session::ids::{CallId, ItemId};

/// How urgent an item is: 0 pauses everything else, 9 has time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Rank(u8);

impl Rank {
    pub const URGENT: Self = Self(0);
    /// As far up as an item rises by waiting.
    pub const FIRST: Self = Self(1);
    pub const LAST: Self = Self(9);

    #[must_use]
    pub fn of(number: u64) -> Option<Self> {
        let number = u8::try_from(number).ok()?;
        (number <= Self::LAST.0).then_some(Self(number))
    }

    #[must_use]
    pub const fn number(self) -> u8 {
        self.0
    }

    /// `steps` further up, and never urgent by that.
    #[must_use]
    pub fn risen(self, steps: u64) -> Self {
        let steps = u8::try_from(steps).unwrap_or(u8::MAX);
        self.min(Self(self.0.saturating_sub(steps)).max(Self::FIRST))
    }
}

impl Default for Rank {
    fn default() -> Self {
        Self(5)
    }
}

impl std::fmt::Display for Rank {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

/// How it is found out whether an item is done.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum How {
    /// This command succeeds.
    Run(String),
    /// The person has an answer to what they asked.
    Answer,
    /// Somebody who did not do it looks at the result; for the lead's own work, a call of its own.
    Look,
    /// A child that has not seen the work reads it.
    Reader,
    /// The person says so.
    User,
}

impl How {
    /// From the word a model gives: one of four, else a command.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text.trim() {
            "" => None,
            "answer" => Some(Self::Answer),
            "look" => Some(Self::Look),
            "reader" => Some(Self::Reader),
            "user" => Some(Self::User),
            command => Some(Self::Run(command.to_owned())),
        }
    }

    #[must_use]
    pub fn say(&self) -> &str {
        match self {
            Self::Run(command) => command,
            Self::Answer => "answer",
            Self::Look => "look",
            Self::Reader => "reader",
            Self::User => "user",
        }
    }

    #[must_use]
    pub fn command(&self) -> Option<&str> {
        match self {
            Self::Run(command) => Some(command),
            _ => None,
        }
    }
}

/// An item as it is put on a list.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Added {
    pub text: String,
    /// From an older log: one whose check is an answer.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub question: bool,
    /// Unknown in an older log.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<Kind>,
    /// What the person wrote that it answers, word for word.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub words: Option<String>,
    #[serde(default)]
    pub rank: Rank,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check: Option<How>,
    /// About how long it may take.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub within_min: Option<u32>,
    /// How hard whoever works on it is to think; else as their session is set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<Effort>,
    /// What has to be verified before it can be done.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub needs: Vec<ItemId>,
    /// The item whose work brought it up.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub found: Option<ItemId>,
    /// The item of somebody else that it goes on with.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<ItemId>,
    /// What it may change beside what its owner may already.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub paths: Vec<String>,
    /// What product settled of the problem that it is part of; of a product item, what that settled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame: Option<Box<str>>,
    /// How each attempt of others before it ended, a line each.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tried: Vec<String>,
    /// What was worked on it before it came here.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub spent_ms: u64,
}

#[allow(clippy::trivially_copy_pass_by_ref)] // serde asks for a reference
const fn is_zero(number: &u64) -> bool {
    *number == 0
}

impl Added {
    #[must_use]
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            ..Self::default()
        }
    }

    #[must_use]
    pub fn of(mut self, kind: Kind) -> Self {
        self.kind = Some(kind);
        self
    }

    /// As `set` has it; what that does not name stays.
    pub(super) fn set(&mut self, set: &Changed) {
        if let Some(text) = &set.text {
            self.text.clone_from(text);
        }
        self.rank = set.rank.unwrap_or(self.rank);
        self.kind = set.kind.or(self.kind);
        self.within_min = set.within_min.or(self.within_min);
        self.effort = set.effort.or(self.effort);
        self.question &= set.check.is_none();
        self.check = set.check.clone().or_else(|| self.check.take());
        if let Some(needs) = &set.needs {
            self.needs.clone_from(needs);
        }
    }

    #[must_use]
    pub fn shown_by(mut self, how: How) -> Self {
        self.check = Some(how);
        self
    }

    /// How it is found out whether it is done, where that was said.
    #[must_use]
    pub fn check(&self) -> Option<&How> {
        if self.question {
            return Some(&How::Answer);
        }
        self.check.as_ref()
    }

    #[must_use]
    pub fn is_question(&self) -> bool {
        self.check() == Some(&How::Answer)
    }
}

/// What is said otherwise of an item.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Changed {
    /// What it is, said otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// Where it stands from now on, with the rank of what it stands beside.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<Place>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rank: Option<Rank>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<Kind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check: Option<How>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub within_min: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<Effort>,
    /// What was found in it that nobody knew of, where whoever works on it has asked for more time
    /// and effort because of that.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub more: Option<String>,
    /// It is begun anew, for the so-manieth time, because what was made was found wanting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempt: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub needs: Option<Vec<ItemId>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hold: Option<Hold>,
    /// How far it is, in a few words.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
}

impl Changed {
    /// Whether it says nothing of how the item is done or judged.
    const fn is_order_only(&self) -> bool {
        self.text.is_none()
            && self.kind.is_none()
            && self.check.is_none()
            && self.within_min.is_none()
            && self.effort.is_none()
            && self.more.is_none()
            && self.attempt.is_none()
            && self.needs.is_none()
            && self.hold.is_none()
            && self.status.is_none()
    }
}

/// Something in the way that is no item and no question. Without words it is gone.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hold {
    pub why: String,
    /// When it goes away by itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until_ms: Option<u64>,
}

/// Why an attempt has ended without a result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Failure {
    /// Its worker ended again and again.
    Crashed,
    /// The turn failed for good.
    Turn(Fault),
    /// Its check fails with the strongest model that it may have; the end of what that printed.
    Check(String),
    /// What its owner says is in the way.
    Cannot(String),
}

impl Failure {
    #[must_use]
    pub fn say(&self) -> String {
        match self {
            Self::Crashed => "its worker ended again and again".to_owned(),
            Self::Turn(fault) => fault.what.clone(),
            Self::Check(printed) => format!("its check fails: {printed}"),
            Self::Cannot(why) => why.clone(),
        }
    }
}

/// What a clock showed. It changes nothing: the state follows from the item and the time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Notice {
    /// More was worked on it than it was given.
    Late { spent_ms: u64 },
    /// Nothing has moved since then.
    Idle { since_ms: u64 },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum ListChange {
    Add(Added),
    Start,
    Set(Changed),
    Done {
        evidence: CallId,
        level: Level,
        /// Of a product item: what it settles, under each of its words.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        frame: Option<Box<str>>,
    },
    Verify {
        ok: bool,
        by: How,
        /// What was seen.
        shown: String,
    },
    Fail {
        why: Failure,
    },
    #[serde(alias = "drop")]
    Cancel {
        #[serde(alias = "owner_words")]
        why: String,
    },
    /// Somebody else goes on with it: a child by its letter, or whoever leads.
    Give {
        to: String,
    },
    Noticed(Notice),
    /// From an older log: done, with what showed it. Never written.
    Close {
        evidence: CallId,
        level: Level,
    },
    #[serde(untagged)]
    Other(Unknown),
}

impl ListChange {
    /// Done, as `evidence` shows.
    #[must_use]
    pub const fn done(evidence: CallId, level: Level) -> Self {
        Self::Done {
            evidence,
            level,
            frame: None,
        }
    }

    /// The stage that it brings an item to, whatever that was in.
    #[must_use]
    pub const fn brings(&self) -> Option<Stage> {
        match self {
            Self::Start => Some(Stage::Going),
            Self::Done { .. } => Some(Stage::Complete),
            Self::Verify { ok: true, .. } | Self::Close { .. } => Some(Stage::Verified),
            Self::Verify { ok: false, .. } => Some(Stage::New),
            Self::Fail { .. } => Some(Stage::Errored),
            Self::Cancel { .. } => Some(Stage::Cancelled),
            Self::Give { .. } => Some(Stage::Given),
            Self::Add(_) | Self::Set(_) | Self::Noticed(_) | Self::Other(_) => None,
        }
    }

    /// Whether an attempt begins with it, which has the whole time of the item for itself.
    #[must_use]
    pub const fn begins(&self) -> bool {
        match self {
            Self::Start => true,
            Self::Set(set) => set.attempt.is_some(),
            _ => false,
        }
    }

    /// How well it is shown that the item is done, where that is what is said.
    #[must_use]
    pub const fn shown_at(&self) -> Option<Level> {
        match self {
            Self::Done { level, .. } | Self::Close { level, .. } => Some(*level),
            _ => None,
        }
    }
}

/// Where an item is, by what was said of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    New,
    Going,
    Errored,
    Complete,
    Verified,
    Cancelled,
    Given,
}

impl Stage {
    pub const ALL: [Self; 7] = [
        Self::New,
        Self::Going,
        Self::Errored,
        Self::Complete,
        Self::Verified,
        Self::Cancelled,
        Self::Given,
    ];

    #[must_use]
    pub const fn word(self) -> &'static str {
        match self {
            Self::New => "new",
            Self::Going => "in progress",
            Self::Errored => "errored",
            Self::Complete => "complete",
            Self::Verified => "verified",
            Self::Cancelled => "cancelled",
            Self::Given => "reassigned",
        }
    }

    /// Whether nothing more is to be done in it.
    #[must_use]
    pub const fn is_over(self) -> bool {
        matches!(self, Self::Verified | Self::Cancelled | Self::Given)
    }

    /// The stage after `change`; `None` where that cannot be said of an item in this one.
    #[must_use]
    pub const fn after(self, change: &ListChange) -> Option<Self> {
        match (self, change) {
            (Self::New | Self::Errored, ListChange::Start) => Some(Self::Going),
            (Self::Going, ListChange::Done { .. }) => Some(Self::Complete),
            (Self::Complete, ListChange::Verify { ok: true, .. })
            | (Self::New | Self::Going | Self::Complete, ListChange::Close { .. }) => {
                Some(Self::Verified)
            }
            (Self::Complete | Self::Verified, ListChange::Verify { ok: false, .. }) => {
                Some(Self::New)
            }
            (Self::New | Self::Going, ListChange::Fail { .. }) => Some(Self::Errored),
            (
                Self::New | Self::Going | Self::Errored | Self::Complete,
                ListChange::Cancel { .. },
            ) => Some(Self::Cancelled),
            (Self::New | Self::Going | Self::Errored, ListChange::Give { .. }) => Some(Self::Given),
            (Self::New | Self::Going | Self::Errored, ListChange::Set(_))
            | (Self::Going, ListChange::Noticed(_))
            | (Self::New, ListChange::Noticed(Notice::Idle { .. })) => Some(self),
            (Self::Complete, ListChange::Set(set)) if set.is_order_only() => Some(self),
            _ => None,
        }
    }
}

#[cfg(test)]
pub(super) mod tests;
