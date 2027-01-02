//! What of a conversation waits for the person.

use serde::Serialize;

use super::{Rank, Room};
use crate::inbox::post::{Kept, PostId};

/// A plan among what waits for the person.
const PAPER: &str = "paper";

/// What waits for the person: a question, or a plan.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Open {
    /// Of a question the reason that it is told with, `question`, `permission` or `run`; or `paper`.
    pub is: String,
    pub id: String,
    pub post: PostId,
    pub at_ms: u64,
    pub say: String,
    /// All of the session waits for it.
    pub stops: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub until_ms: Option<u64>,
}

impl Open {
    fn plan(post: &PostId, at_ms: u64, say: String) -> Self {
        Self {
            is: PAPER.to_owned(),
            id: post.to_string(),
            post: post.clone(),
            at_ms,
            say,
            stops: false,
            until_ms: None,
        }
    }
}

impl Room {
    /// What waits for the person, the longest wait first. What they have put away waits no more,
    /// but for its questions.
    pub(super) fn open(&self) -> Vec<Open> {
        let mut open: Vec<Open> = self.open_questions().collect();
        if !self.is_put_away() {
            open.extend(self.plans());
        }
        open.sort_by_key(|open| open.at_ms);
        open
    }

    /// The plans without the person's yes.
    fn plans(&self) -> impl Iterator<Item = Open> {
        self.drafts.newest().filter_map(|((at_ms, post), version)| {
            let say = version.wants_a_yes.clone()?;
            let waits = !self.is_decided(post) && !self.is_gone(post);
            waits.then(|| Open::plan(post, *at_ms, say))
        })
    }

    pub(super) fn last_ms(&self) -> u64 {
        self.last.as_ref().map_or(0, |((at_ms, _), ..)| *at_ms)
    }

    /// Whether the person has put it away after its last words.
    pub(super) fn is_put_away(&self) -> bool {
        let is_put = |(rank, kept): &(Rank, Kept)| kept.archived && rank.0 >= self.last_ms();
        self.kept.as_ref().is_some_and(is_put)
    }
}
