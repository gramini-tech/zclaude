//! What the person says in a conversation or a channel, and where it goes.

use super::names;
use super::{Given, wrong};
use crate::agui::event::Role;
use crate::inbox::channels::Channel;
use crate::inbox::chat::Chat;
use crate::inbox::post::{Post, RoomId, What};
use crate::inbox::scribe::message;
use crate::model::api::ApiError;
use crate::session::called::Called;
use crate::session::reading::title_of;

impl Given {
    /// Where a reply goes that was written in a channel: to the conversation from which that shows
    /// something.
    fn goes_to(&self, chat: &Chat, room: RoomId) -> Result<RoomId, ApiError> {
        if !Channel::of(&room).is_some_and(Channel::is_view) {
            return Ok(room);
        }
        let of = self.thread.as_ref().and_then(|of| chat.room_of(of));
        let of = of.filter(|of| *of != room);
        of.ok_or_else(|| wrong("Nobody listens there: reply to something that an agent said."))
    }

    /// What is left in a channel for notes and is no reply.
    fn note(mut self, room: RoomId) -> Result<Post, ApiError> {
        let id = self.id()?;
        let content = self.content()?;
        let message = message(&id, Role::User, &content);
        let title = self.title.take();
        let title = title.unwrap_or_else(|| title_of(&message.words()));
        let replaces = self.replaces.take();
        let what = What::Note {
            title,
            replaces,
            message,
        };
        Ok(self.post(id, room, what))
    }

    pub(super) fn message(
        mut self,
        chat: &Chat,
        room: RoomId,
        all: &[Called],
    ) -> Result<Post, ApiError> {
        let room = self.goes_to(chat, room)?;
        let takes_notes = Channel::of(&room).is_some_and(Channel::takes_notes);
        if takes_notes && self.thread.is_none() {
            return self.note(room);
        }
        let id = self.id()?;
        let content = self.content()?;
        let thread = self.thread.take();
        let thread = thread.map(|of| {
            match chat.room(&room, |room| (room.knows(&of), room.thread_of(&of))) {
                Some((true, first)) => Ok(first),
                _ => Err(wrong("What it replies to is not in this conversation.")),
            }
        });
        let message = message(&id, Role::User, &content);
        let post = Post {
            thread: thread.transpose()?,
            quotes: std::mem::take(&mut self.quotes),
            to: std::mem::take(&mut self.to),
            ..self.post(id, room, What::Message { message })
        };
        names::addressed(post, chat, all)
    }
}
