//! Which posts the log of a session makes. Code decides it, from what the log shows, so nothing
//! that was said to somebody is lost because a model forgot to send it, and nothing is lost by
//! the surface it was typed on. A post is named after its order or event: made twice, it is one.

mod known;
mod turn;
mod voice;
mod word;

use std::collections::BTreeMap;

use serde_json::Value;

use super::chat::Chat;
use super::handed::told_by;
use super::post::{By, Post, PostId, What};
use crate::session::block::{Block, say_all};
use crate::session::event::{Author, Body, Event, Opened, Part};
use crate::session::ground::project_of;
use crate::session::ids::ItemId;
use crate::session::journal::still_of;
use crate::session::reading::{TITLE, title_of};
use crate::session::word::Word;
use known::Known;
use turn::{Turn, addressed};
use voice::Voice;
pub use voice::{message, room_of};

/// Reads one session, event by event.
#[derive(Debug)]
pub struct Scribe {
    voice: Voice,
    turn: Turn,
    title: String,
}

impl Scribe {
    #[must_use]
    pub fn of(opened: Opened, child: Option<String>, title: String) -> Self {
        Self {
            voice: Voice { opened, child },
            turn: Turn::default(),
            title,
        }
    }

    #[must_use]
    pub const fn opened(&self) -> &Opened {
        &self.voice.opened
    }

    /// The posts that `event` makes. What a child says beside its questions is for its lead.
    pub fn take(&mut self, event: &Event, chat: &Chat) -> Vec<Post> {
        let known = &Known::of(chat, &self.voice.opened);
        let mut posts = self.voice.asks(event, known);
        let is_child = self.voice.opened.parent.is_some();
        let tells = (!is_child).then(|| self.tells(event, known));
        posts.extend(tells.into_iter().flatten());
        posts
    }

    fn tells(&mut self, event: &Event, known: &Known<'_>) -> Vec<Post> {
        match &event.body {
            Body::Said { id, by, content } => self.said(event, (id, by, content), known),
            Body::Shown { id, asked, blocks } => {
                self.voice.shown(event, (id, asked, blocks), known)
            }
            Body::Replied { parts, upto, .. } => self.replied(event, (parts, *upto), known),
            Body::Ended { said, how } => self.turn.ends(&self.voice, event, (said, how), known),
            Body::Rewound { to, .. } => self.rewound(event, *to),
            Body::Set { values } => self.titled(event, values),
            Body::Rang(word) => self.rang(event, word, known),
            body => {
                if let Some(post) = still_of(body) {
                    self.turn.knows(post, event.seq);
                }
                self.voice.tells_beside(event)
            }
        }
    }

    /// Its last words are for the person, once the turn is over; and those that it was asked for.
    fn replied(
        &mut self,
        event: &Event,
        (parts, upto): (&[Part], u64),
        known: &Known<'_>,
    ) -> Vec<Post> {
        let answer = self.turn.says(parts, upto);
        let answer = answer.map(|(owed, words)| {
            let post = self.voice.tells(event, &[Block::text(words)]);
            addressed(post, owed, known)
        });
        answer.into_iter().collect()
    }

    /// What the person has said in the middle of the work and the agent has passed over: named
    /// once, for the agent to be told.
    pub fn passes_over(&mut self, chat: &Chat) -> Option<PostId> {
        let known = Known::of(chat, &self.voice.opened);
        self.turn.passes_over(&known)
    }

    fn rang(&mut self, event: &Event, word: &Word, known: &Known<'_>) -> Vec<Post> {
        let post = self.voice.word(event, word, known);
        let post = post.map(|post| {
            let owed = self.turn.answered(&word.answers, known);
            addressed(post, owed, known)
        });
        let version = post.as_ref().and_then(Post::version);
        let became = self.voice.became(event, (&word.became, version), known);
        post.into_iter().chain(became).collect()
    }

    fn rewound(&mut self, event: &Event, to: u64) -> Vec<Post> {
        self.turn = Turn::default();
        let what = What::Unlearned { from: to };
        vec![self.voice.post(event, By::Harness, what)]
    }

    fn titled(&mut self, event: &Event, values: &BTreeMap<String, Value>) -> Vec<Post> {
        let title = values.get(TITLE).and_then(Value::as_str).map(title_of);
        let title = title.into_iter().map(|title| {
            self.title.clone_from(&title);
            self.voice.post(event, By::Harness, What::Titled { title })
        });
        title.collect()
    }

    /// The conversation begins with the first thing that anybody says in it.
    fn begins(&mut self, event: &Event, content: &[Block], known: &Known<'_>) -> Option<Post> {
        if self.title.is_empty() {
            self.title = title_of(&say_all(content));
        }
        if known.has_begun() {
            return None;
        }
        let opened = &self.voice.opened;
        let from = opened.begun.as_ref().map(|begun| begun.by.name.clone());
        let what = What::Began {
            session: opened.id.clone(),
            title: self.title.clone(),
            project: project_of(&opened.cwd),
            laid: opened.laid.clone(),
            machine: opened.machine.clone(),
            from: from.or_else(|| opened.moved_from.as_ref().map(ToString::to_string)),
        };
        let id = PostId(format!("{}.began", opened.id));
        Some(self.voice.post_as(id, event, By::Harness, what))
    }

    fn said(
        &mut self,
        event: &Event,
        (id, by, content): (&ItemId, &Author, &[Block]),
        known: &Known<'_>,
    ) -> Vec<Post> {
        let mut posts: Vec<Post> = self.begins(event, content, known).into_iter().collect();
        if let Some(post) = told_by(id.as_str()) {
            posts.push(self.voice.taken(event, &post, known));
            self.turn.hears(post, event.seq);
            return posts;
        }
        // The answer to a question stands there as one.
        let is_yours = matches!(by, Author::Owner { .. }) && !id.is_answer();
        if is_yours {
            let id = PostId(id.0.clone());
            let by = self.voice.by(by, false);
            posts.extend(self.voice.yours(event, (&id, by, content), known));
            self.turn.hears(id, event.seq);
        }
        posts
    }
}
