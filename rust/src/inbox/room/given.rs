//! What the person wrote in a conversation, and which of it a session has still to get.

use super::asks::{Answer, Question};
use super::{Rank, Room};
use crate::inbox::channels::Channel;
use crate::inbox::post::{Post, PostId, What};
use crate::session::ids::SessionId;

/// Something of the person's that a session has to hear of.
#[derive(Debug, Clone)]
pub(super) enum Given {
    /// For those that it names, where it names some.
    Words(Vec<SessionId>),
    Answer {
        interrupt_id: String,
        say: String,
    },
    /// Other words for a post, which are news only to who has the first ones.
    Edited(PostId),
    /// A sign on what the session of the post said.
    Sign,
}

impl Room {
    /// How the person's post `id` was meant for a session.
    fn given_as(&self, id: &PostId) -> Option<&Given> {
        let mut given = self.given.iter();
        given.find(|((_, of), _)| of == id).map(|(_, given)| given)
    }

    /// The first post of the thread that a reply to `id` belongs to: for other words, that of the
    /// post they are for, and for an answer that of its question.
    #[must_use]
    pub fn thread_of(&self, id: &PostId) -> PostId {
        let asked = |question: &Question| question.asked.as_ref().map(|(post, ..)| post.clone());
        let about = match self.given_as(id) {
            Some(Given::Edited(of)) => Some(of.clone()),
            Some(Given::Answer { interrupt_id, .. }) => {
                self.questions.get(interrupt_id).and_then(asked)
            }
            _ => None,
        };
        let id = about.unwrap_or_else(|| id.clone());
        let line = self.lines.get(&id);
        let first = line.and_then(|line| line.thread.clone());
        first.unwrap_or(id)
    }

    /// The person's posts that a session has still to get, each with its time.
    #[must_use]
    pub fn waiting(&self) -> Vec<(u64, PostId)> {
        let waits = |(_, id): &Rank, given: &Given| match given {
            Given::Words(to) if !to.is_empty() => to.iter().any(|one| !self.is_taken_by(id, one)),
            Given::Words(_) | Given::Sign => !self.is_taken(id),
            Given::Edited(of) => self.is_taken(of) && !self.is_taken(id),
            Given::Answer { interrupt_id, say } => {
                let question = self.questions.get(interrupt_id);
                let is_in = |((is_late, _), answer): (&(bool, Rank), &Answer)| {
                    !is_late && answer.said.say == *say
                };
                let is_known = question.is_some_and(|one| one.given.iter().any(is_in));
                !is_known && !self.is_taken(id)
            }
        };
        let waiting = self.given.iter();
        let waiting = waiting.filter(|(rank, given)| waits(rank, given) && !self.is_gone(&rank.1));
        waiting.map(|(rank, _)| rank.clone()).collect()
    }

    /// What was changed in the post `id` by the person, where the session has not heard of it.
    #[must_use]
    pub fn changed(&self, id: &PostId) -> Option<PostId> {
        let changes = self.given.iter().rev();
        let mut changes =
            changes.filter(|(_, given)| matches!(given, Given::Edited(of) if of == id));
        let ((_, last), _) = changes.next()?;
        (!self.is_taken(last)).then(|| last.clone())
    }

    pub(super) fn gives(&mut self, post: &Post, rank: &Rank) {
        let given = match &post.what {
            // It goes along when the person has looked through all of it.
            What::Message { .. } if post.comments_on().is_some() => return,
            // What is said to all goes along with the next request of each.
            What::Message { .. } if post.to.is_empty() && Channel::of(&post.room).is_some() => {
                return;
            }
            What::Message { .. } => Given::Words(post.to.clone()),
            What::Resume {
                interrupt_id, say, ..
            } => Given::Answer {
                interrupt_id: interrupt_id.clone(),
                say: say.clone(),
            },
            What::Edited { of, .. } => Given::Edited(of.clone()),
            What::Sign { .. } => Given::Sign,
            _ => return,
        };
        self.given.insert(rank.clone(), given);
    }
}
