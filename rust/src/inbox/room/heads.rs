//! A conversation as a list shows it, and in which order the list has them.

use serde::Serialize;

use super::asks::Open;
use super::named::Began;
use super::{Rank, Room, Sort, first_line};
use crate::inbox::post::{By, Kept, Post, RoomId};

/// A conversation in which nothing happened for so long, and nothing is open, is put away.
const QUIET_MS: u64 = 7 * 24 * 3_600_000;

/// What was said last.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Last {
    pub at_ms: u64,
    pub by: By,
    pub text: String,
}

impl Last {
    #[must_use]
    pub fn of(post: &Post) -> Self {
        Self {
            at_ms: post.at_ms,
            by: post.by.clone(),
            text: first_line(&post.say()),
        }
    }
}

#[allow(clippy::trivially_copy_pass_by_ref)] // serde asks for a reference
const fn is_zero(count: &usize) -> bool {
    *count == 0
}

/// A conversation as a list shows it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Head {
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent: Option<Began>,
    #[serde(flatten)]
    pub kept: Kept,
    pub unread: usize,
    /// The longest first.
    pub open: Vec<Open>,
    /// Since when the oldest of the person's messages has no answer.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owed_ms: Option<u64>,
    /// What was left here as a note, and the person is not through with.
    #[serde(skip_serializing_if = "is_zero")]
    pub notes: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last: Option<Last>,
}

/// Where a conversation stands in a list: the ones that wait for the person first, the longest wait
/// before the others, then what is unread, then where work goes on, each newest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Order(u8, u64);

impl Head {
    #[must_use]
    pub fn rank(&self, is_working: bool) -> Order {
        if let Some(open) = self.open.first() {
            return Order(0, open.at_ms);
        }
        let last = u64::MAX - self.last.as_ref().map_or(0, |last| last.at_ms);
        let of = match () {
            () if self.unread > 0 => 1,
            () if self.kept.archived => 5,
            () if self.kept.pinned => 2,
            () if is_working => 3,
            () => 4,
        };
        Order(of, last)
    }
}

/// What happened in a conversation while nobody looked.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Missed {
    pub id: RoomId,
    pub title: String,
    /// Messages of its agents.
    pub said: usize,
    pub failed: usize,
    pub asked: usize,
    pub unread: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last: Option<Last>,
}

impl Room {
    /// As a list shows it.
    #[must_use]
    pub fn head(&self, now: u64) -> Head {
        let seen = || self.lines.iter().filter(|(id, _)| !self.is_gone(id));
        let owed = seen().filter(|(id, line)| line.sort == Sort::Yours && !self.is_answered(id));
        let owed_ms = owed.map(|(_, line)| line.at_ms).min();
        let unread = seen().filter(|(id, line)| self.is_unread(id, line, now));
        let unread = unread.count();
        let open = self.open();
        let kept = self.kept_now(now, open.is_empty() && unread == 0);
        Head {
            title: self.title(),
            agent: self.agent().cloned(),
            kept,
            unread,
            open,
            owed_ms,
            notes: 0,
            last: self.last(),
        }
    }

    /// The name that the person gave it, else that of the work.
    #[must_use]
    pub fn title(&self) -> String {
        let given = self.title.as_ref().map(|(_, title)| title.clone());
        self.kept().title.or(given).unwrap_or_default()
    }

    fn last(&self) -> Option<Last> {
        let ((at_ms, _), by, text) = self.last.as_ref()?;
        Some(Last {
            at_ms: *at_ms,
            by: by.clone(),
            text: text.clone(),
        })
    }

    /// How it is kept: put away once it `is_done`, where the person said so
    /// after its last words, or it has been quiet for long.
    fn kept_now(&self, now: u64, is_done: bool) -> Kept {
        let last_ms = self.last.as_ref().map_or(0, |((at_ms, _), ..)| *at_ms);
        let mut kept = self.kept();
        let is_put = |(rank, kept): &(Rank, Kept)| kept.archived && rank.0 >= last_ms;
        let is_put_away = self.kept.as_ref().is_some_and(is_put);
        let is_quiet = now.saturating_sub(last_ms) > QUIET_MS && !kept.pinned;
        kept.archived = is_done && (is_quiet || is_put_away);
        kept
    }

    /// What came after `at`; `None`: nothing.
    #[must_use]
    pub fn missed(&self, id: &RoomId, at: u64, now: u64) -> Option<Missed> {
        let new = self.lines.iter();
        let new = new.filter(|(id, line)| line.at_ms > at && !self.is_gone(id));
        let new: Vec<Sort> = new.map(|(_, line)| line.sort).collect();
        let count = |of: Sort| new.iter().filter(|sort| **sort == of).count();
        let head = self.head(now);
        let is_news = new.iter().any(|sort| sort.is_news());
        is_news.then(|| Missed {
            id: id.clone(),
            title: head.title,
            said: count(Sort::News),
            failed: count(Sort::Trouble),
            asked: head.open.iter().filter(|open| open.at_ms > at).count(),
            unread: head.unread,
            last: head.last,
        })
    }
}
