//! The running turn of a session: what the person said in it, which wants an answer when it is over.

use super::voice::{Voice, message};
use crate::agui::event::Role;
use crate::agui::words;
use crate::inbox::handed::told_by;
use crate::inbox::post::{By, Post, PostId, What};
use crate::session::block::Block;
use crate::session::event::{Event, Part, TurnEnd};
use crate::session::ids::ItemId;

use super::known::Known;

/// Said where a turn is over and none of its words are for the person.
const NOTHING: &str = "It has ended its turn without a word.";
const STOPPED: &str = "It was stopped before it answered.";

#[derive(Debug, Default)]
pub(super) struct Turn {
    /// The person's messages in it.
    owed: Vec<PostId>,
    /// The last words of the model.
    words: String,
}

/// Whether `said`, what a turn has read, holds the post `id`.
fn holds(said: &[ItemId], id: &PostId) -> bool {
    let mut said = said.iter().map(ItemId::as_str);
    said.any(|item| item == id.0 || told_by(item).as_ref() == Some(id))
}

impl Turn {
    pub fn hears(&mut self, post: PostId) {
        self.owed.push(post);
    }

    pub fn says(&mut self, parts: &[Part]) {
        let words = Part::texts(parts).join("\n\n");
        if !words.is_empty() {
            self.words = words;
        }
    }

    /// The person's messages in it that nobody has answered: they are now.
    pub fn answered(&mut self, known: &Known<'_>) -> Vec<PostId> {
        let mut owed = std::mem::take(&mut self.owed);
        owed.retain(|id| !known.is_answered(id));
        owed
    }

    /// It is over. Whatever the person said in it has an answer now, where the agent has not
    /// given one of its own: its last words, or why there are none.
    pub fn ends(
        &mut self,
        voice: &Voice,
        event: &Event,
        (said, how): (&[ItemId], &TurnEnd),
        known: &Known<'_>,
    ) -> Vec<Post> {
        let words = std::mem::take(&mut self.words);
        let owed = std::mem::take(&mut self.owed);
        let (mut open, left): (Vec<_>, Vec<_>) = owed.into_iter().partition(|id| holds(said, id));
        self.owed = left;
        open.retain(|id| !known.is_answered(id));
        let is_broken = matches!(how, TurnEnd::Failed(_) | TurnEnd::Refused);
        let post = (is_broken || !open.is_empty()).then(|| last_words(voice, event, how, &words));
        let post = post.map(|post| addressed(post, open, known));
        post.into_iter().collect()
    }
}

fn last_words(voice: &Voice, event: &Event, how: &TurnEnd, words: &str) -> Post {
    let says = |by: By, role: Role, words: &str| {
        let id = PostId::of_event(&voice.opened.id, event.seq);
        let message = message(&id, role, &[Block::text(words)]);
        voice.post(event, by, What::Message { message })
    };
    let fails = |message: String| voice.post(event, By::Harness, What::Error { message });
    match how {
        TurnEnd::Failed(fault) => fails(words::fault(fault)),
        TurnEnd::Refused => fails("The model refused.".to_owned()),
        TurnEnd::Stopped => says(By::Harness, Role::System, STOPPED),
        TurnEnd::Done if words.is_empty() => says(By::Harness, Role::System, NOTHING),
        TurnEnd::Done => says(voice.agent(), Role::Assistant, words),
    }
}

/// `post` as the answer to `open`, in the thread and the conversation of the last of them. A plan
/// stays with its other versions.
pub(super) fn addressed(mut post: Post, open: Vec<PostId>, known: &Known<'_>) -> Post {
    let is_plan = matches!(post.what, What::Plan { .. });
    if let Some(last) = open.last().filter(|_| !is_plan) {
        let place = known.place(last);
        let (room, thread) = place.unwrap_or_else(|| (post.room.clone(), last.clone()));
        post.room = room;
        post.thread = Some(thread);
    }
    post.answers = open;
    post
}
