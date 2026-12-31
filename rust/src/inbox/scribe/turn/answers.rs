//! Which of the person's messages a word of the agent is the answer to.

use super::{Known, Turn};
use crate::inbox::handed::told_by;
use crate::inbox::post::PostId;
use crate::session::ids::ItemId;
use crate::session::word::Answers;

/// The post that the person's words `id` are, or tell of.
fn post_of(id: &ItemId) -> PostId {
    told_by(id.as_str()).unwrap_or_else(|| PostId(id.0.clone()))
}

impl Turn {
    /// The person's messages that a word is the answer to.
    pub fn answered(&mut self, answers: &Answers, known: &Known<'_>) -> Vec<PostId> {
        match answers {
            Answers::None => Vec::new(),
            Answers::These(ids) => ids.iter().map(post_of).collect(),
            Answers::Read => self.settles(known),
        }
    }

    /// What the agent answers with a word of its own. What it was set to work with has besides
    /// that the end of the work, which would be lost otherwise.
    fn settles(&mut self, known: &Known<'_>) -> Vec<PostId> {
        let has_read = self.owed.iter_mut().filter(|owed| owed.read > 0);
        let (between, first): (Vec<_>, Vec<_>) = has_read.partition(|owed| owed.is_between);
        let new = between.into_iter().filter(|owed| !owed.is_settled);
        let new = new.map(|owed| {
            owed.is_settled = true;
            owed.post.clone()
        });
        let new: Vec<PostId> = new.collect();
        if new.is_empty() {
            let first = first.into_iter().map(|owed| owed.post.clone());
            return unanswered(first.collect(), known);
        }
        unanswered(new, known)
    }
}

/// Those of `posts` that have no answer at all, else all of them.
pub(super) fn unanswered(posts: Vec<PostId>, known: &Known<'_>) -> Vec<PostId> {
    let is_open = |id: &PostId| !known.is_answered(id);
    if posts.iter().any(is_open) {
        posts.into_iter().filter(is_open).collect()
    } else {
        posts
    }
}
