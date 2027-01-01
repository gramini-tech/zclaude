//! What the inbox knows already, as the scribe of one session asks for it.

use super::voice::room_of;
use crate::inbox::chat::Chat;
use crate::inbox::post::{By, PostId, RoomId};
use crate::inbox::room::{Rank, Room};
use crate::session::ask::Ask;
use crate::session::event::Opened;
use crate::session::ids::{AskId, SessionId};

pub(super) struct Known<'a> {
    chat: &'a Chat,
    room: RoomId,
    session: SessionId,
}

impl<'a> Known<'a> {
    pub fn of(chat: &'a Chat, opened: &Opened) -> Self {
        Self {
            chat,
            room: room_of(opened),
            session: opened.id.clone(),
        }
    }

    /// The conversation of a post, and the first one of its thread.
    pub fn place(&self, id: &PostId) -> Option<(RoomId, PostId)> {
        let room = self.chat.room_of(id)?;
        let thread = self.chat.room(&room, |room| room.thread_of(id))?;
        Some((room, thread))
    }

    /// The version of its document `path` that the session had shown before `rank`.
    pub fn last_version(&self, path: &str, rank: &Rank) -> Option<(PostId, u32)> {
        let by = By::Agent {
            session: self.session.clone(),
            child: None,
        };
        let last = |room: &Room| room.last_version(&by, path, rank);
        self.chat.room(&self.room, last).flatten()
    }

    /// The person's comment whose id begins with `start`, and the version of what it is about.
    pub fn comment(&self, start: &str) -> Option<(PostId, u32)> {
        let comment = |room: &Room| room.comment(start);
        self.chat.room(&self.room, comment).flatten()
    }

    pub fn is_answered(&self, id: &PostId) -> bool {
        let room = self.chat.room_of(id);
        room.and_then(|room| self.chat.room(&room, |room| room.is_answered(id)))
            .unwrap_or(false)
    }

    /// The questions of the session that nobody has answered.
    pub fn unanswered(&self) -> Vec<String> {
        let unanswered = |room: &Room| room.unanswered(&self.session);
        self.chat.room(&self.room, unanswered).unwrap_or_default()
    }

    pub fn has_begun(&self) -> bool {
        let has = self.chat.room(&self.room, |room| room.has(&self.session));
        has.unwrap_or(false)
    }

    pub fn ask(&self, id: &AskId) -> Option<Ask> {
        self.chat
            .room(&self.room, |room| room.ask(id.as_str()))
            .flatten()
    }
}
