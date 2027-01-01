//! How one post of a conversation looks now, by what the others say of it.

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;

use super::asks::{Question, Settled};
use super::marks::Marks;
use super::{Line, Room};
use crate::inbox::post::{How, PostId};

/// What can be so of a post, or not.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Look {
    /// The person has not seen it.
    Unread,
    /// It is in the agent's context.
    Read,
    Edited,
    /// The session does not know of it any more.
    Unlearned,
}

/// What is known of a post beside itself.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct About {
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub is: BTreeSet<Look>,
    /// The post with the last answer.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub answer: Option<PostId>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub signs: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub later_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub question: Option<Settled>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub became: Option<(u32, How)>,
    /// The version of a paper, or the note, that came after this one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next: Option<PostId>,
}

impl Room {
    /// What is known of the post `id` beside itself.
    #[must_use]
    pub fn about(&self, id: &PostId, now: u64) -> About {
        let marks = self.marks.get(id).cloned().unwrap_or_default();
        let is_of = |question: &&Question| {
            let asked = question.asked.as_ref();
            asked.is_some_and(|(post, ..)| post == id)
        };
        let signs = marks.signs.iter();
        let signs = signs.filter(|(_, (_, sign))| !sign.is_empty());
        About {
            is: self.look(id, &marks, now),
            answer: marks.answered.last().map(|(_, post)| post.clone()),
            signs: signs
                .map(|(by, (_, sign))| (by.clone(), sign.clone()))
                .collect(),
            later_ms: marks.later.map(|(_, until)| until).filter(|at| *at > now),
            question: self.questions.values().find(is_of).map(Question::settled),
            became: marks.became.map(|(_, version, how)| (version, how)),
            next: marks.next,
        }
    }

    fn look(&self, id: &PostId, marks: &Marks, now: u64) -> BTreeSet<Look> {
        let line = self.lines.get(id);
        let stands = line.and_then(|line| line.stands.as_ref());
        let mut at = marks.taken.iter().chain(stands);
        let looks = [
            (
                Look::Unread,
                line.is_some_and(|line| self.is_unread(id, line, now)),
            ),
            (Look::Read, !marks.taken.is_empty()),
            (Look::Edited, marks.edited.is_some()),
            (Look::Unlearned, at.any(|at| self.is_unlearned(at))),
        ];
        let looks = looks.into_iter().filter(|(_, is)| *is);
        looks.map(|(look, _)| look).collect()
    }

    pub(super) fn is_unread(&self, id: &PostId, line: &Line, now: u64) -> bool {
        let later = self.marks.get(id).and_then(|marks| marks.later.as_ref());
        if let Some((_, until)) = later {
            return *until <= now && self.read_ms < *until;
        }
        let read = self.read.get(line.place.writer.as_ref());
        line.sort.is_news() && read.is_none_or(|read| *read < line.place.n)
    }

    pub(super) fn is_gone(&self, id: &PostId) -> bool {
        self.marks.get(id).is_some_and(|marks| marks.is_removed)
    }
}
