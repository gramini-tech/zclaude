//! The running turn of a session: what the person said in it, which wants an answer when it is
//! over, and once more a word before that where the turn takes long.

mod answers;

use super::voice::{Voice, message};
use crate::agui::event::Role;
use crate::agui::words;
use crate::inbox::handed::told_by;
use crate::inbox::post::{By, Post, PostId, What};
use crate::session::block::Block;
use crate::session::event::{Event, Part, TurnEnd, calls};
use crate::session::ids::ItemId;

use super::known::Known;
use answers::unanswered;

/// Said where a turn is over and none of its words are for the person.
const NOTHING: &str = "It has ended its turn without a word.";
const STOPPED: &str = "It was stopped before it answered.";
/// So many replies may pass over what the person has said in the middle of the work.
const PASSED: u32 = 3;

/// Something that the person has said, and that the turn's end answers at the latest.
#[derive(Debug)]
struct Owed {
    post: PostId,
    seq: u64,
    /// It came while the work was under way.
    is_between: bool,
    /// How many replies have read it.
    read: u32,
    /// The agent knows that it still waits.
    is_told: bool,
    /// The agent itself has given an answer. One that was given beside its work is none of its own.
    is_settled: bool,
}

#[derive(Debug, Default)]
pub(super) struct Turn {
    owed: Vec<Owed>,
    /// The last words of the model.
    words: String,
    has_replied: bool,
    /// The note after which the next words are an answer.
    asked: Option<u64>,
}

/// Whether `said`, what a turn has read, holds the post `id`.
fn holds(said: &[ItemId], id: &PostId) -> bool {
    let mut said = said.iter().map(ItemId::as_str);
    said.any(|item| item == id.0 || told_by(item).as_ref() == Some(id))
}

/// Whether a request that held the log up to `upto` had event `seq`. Some harnesses do not say.
const fn has_read(upto: u64, seq: u64) -> bool {
    upto == 0 || upto >= seq
}

impl Turn {
    pub fn hears(&mut self, post: PostId, seq: u64) {
        self.owed.push(Owed {
            post,
            seq,
            is_between: self.has_replied,
            read: 0,
            is_told: false,
            is_settled: false,
        });
    }

    /// A reply whose request held the log up to `upto`; the posts that its words answer, where the
    /// agent was asked for some and goes on with its work after them.
    pub fn says(&mut self, parts: &[Part], upto: u64) -> Option<(Vec<PostId>, String)> {
        self.has_replied = true;
        let words = Part::texts(parts).join("\n\n");
        let read = |owed: &&mut Owed| has_read(upto, owed.seq);
        self.owed
            .iter_mut()
            .filter(read)
            .for_each(|owed| owed.read += 1);
        if words.is_empty() {
            return None;
        }
        self.words.clone_from(&words);
        let is_asked = self.asked.is_some_and(|seq| has_read(upto, seq));
        if !is_asked || calls(parts).next().is_none() {
            return None;
        }
        self.asked = None;
        let told = self.owed.iter().filter(|owed| owed.is_told);
        let told: Vec<PostId> = told.map(|owed| owed.post.clone()).collect();
        (!told.is_empty()).then_some((told, words))
    }

    /// The agent was told, with event `seq`, that `post` still waits.
    pub fn knows(&mut self, post: &str, seq: u64) {
        let mut owed = self.owed.iter_mut();
        if let Some(owed) = owed.find(|owed| owed.post.0 == post) {
            owed.is_told = true;
            self.asked = Some(seq);
        }
    }

    /// What the person said in the middle of the work, and the agent has passed over too often
    /// now: said once.
    pub fn passes_over(&mut self, known: &Known<'_>) -> Option<PostId> {
        let is_due = |owed: &&mut Owed| {
            let is_open = !owed.is_told && !owed.is_settled;
            owed.is_between && is_open && owed.read >= PASSED && !known.is_answered(&owed.post)
        };
        let owed = self.owed.iter_mut().find(is_due)?;
        owed.is_told = true;
        Some(owed.post.clone())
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
        let now = std::mem::take(self);
        let (over, left): (Vec<_>, Vec<_>) = now
            .owed
            .into_iter()
            .partition(|owed| holds(said, &owed.post));
        self.owed = left;
        let open = over.into_iter().filter(|owed| !owed.is_settled);
        let open = unanswered(open.map(|owed| owed.post).collect(), known);
        let is_broken = matches!(how, TurnEnd::Failed(_) | TurnEnd::Refused);
        let has_to = is_broken || !open.is_empty();
        let post = has_to.then(|| last_words(voice, event, how, &now.words));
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

/// `post` as the answer to `open`, in the thread and the conversation of the last of them. A paper
/// stays with its other versions.
pub(super) fn addressed(mut post: Post, open: Vec<PostId>, known: &Known<'_>) -> Post {
    let is_paper = matches!(post.what, What::Paper { .. });
    if let Some(last) = open.last().filter(|_| !is_paper) {
        let place = known.place(last);
        let (room, thread) = place.unwrap_or_else(|| (post.room.clone(), last.clone()));
        post.room = room;
        post.thread = Some(thread);
    }
    post.answers = open;
    post
}
