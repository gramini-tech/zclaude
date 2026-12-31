//! What a post of the person's comes to for the sessions that are to hear it: the words with what
//! they refer to, an answer, or a line that goes along with the next request.

mod marks;
mod reader;
mod words;

use std::io;

use super::chat::Chat;
use super::post::{By, Post, PostId, What};
use crate::agui::event::Message;
use crate::agui::tell::OURS;
use crate::session::block::Block;
use crate::session::ids::{AskId, SessionId};
pub use reader::Reader;

/// After the id of a post: the order that tells of it, where the post itself is not what is said.
const TELLS: char = '~';

/// For one session.
#[derive(Debug, Clone, PartialEq)]
pub enum Handed {
    /// The person says it, and wants an answer.
    Words {
        session: SessionId,
        order: String,
        content: Vec<Block>,
    },
    /// To know, no more.
    Aside {
        session: SessionId,
        order: String,
        text: String,
    },
    Answer {
        session: SessionId,
        ask: AskId,
        value: serde_json::Value,
        /// What is said where the question was closed by then.
        otherwise: Vec<Block>,
    },
}

impl Handed {
    /// What the session is to read.
    #[must_use]
    pub fn content(&self) -> &[Block] {
        match self {
            Self::Words { content, .. } => content,
            _ => &[],
        }
    }

    #[must_use]
    pub const fn session(&self) -> &SessionId {
        match self {
            Self::Words { session, .. }
            | Self::Aside { session, .. }
            | Self::Answer { session, .. } => session,
        }
    }
}

/// The order that tells a session of the post `id`.
#[must_use]
pub fn telling(id: &PostId) -> String {
    format!("{id}{TELLS}")
}

/// As much of the id of a comment as tells it from the others: what an agent calls it by.
#[must_use]
pub fn short(id: &PostId) -> String {
    id.0.chars().take(8).collect()
}

/// The post that `order` tells of, if it is one of those.
#[must_use]
pub fn told_by(order: &str) -> Option<PostId> {
    order.strip_suffix(TELLS).map(PostId::from)
}

/// Whether something of it may have to be handed on.
#[must_use]
pub const fn is_to_hand_on(post: &Post) -> bool {
    match (&post.by, &post.what) {
        // Whoever has the first words by now has still to hear of the others.
        (_, What::Taken { .. }) => true,
        (By::You { .. }, _) => post.stands.is_none(),
        _ => false,
    }
}

/// What a message shows.
#[must_use]
pub fn blocks_of(message: &Message) -> Vec<Block> {
    let ours = message.metadata.as_ref().and_then(|more| more.get(OURS));
    let blocks = ours.and_then(|ours| ours.get("blocks")).cloned();
    let blocks = blocks.and_then(|blocks| serde_json::from_value(blocks).ok());
    blocks.unwrap_or_else(|| vec![Block::text(message.words())])
}

fn first_line(text: &str) -> String {
    let line = text.lines().map(str::trim).find(|line| !line.is_empty());
    line.unwrap_or_default().chars().take(160).collect()
}

/// The post `id` with what every session has still to hear of it; `None`: nothing is known of it.
///
/// # Errors
///
/// The disk does not give it.
pub fn of(chat: &Chat, id: &PostId) -> io::Result<Option<(Post, Vec<Handed>)>> {
    let Some(post) = chat.one(id)? else {
        return Ok(None);
    };
    let reader = Reader::of(chat, post.room.clone());
    reader.heard(post)
}
