//! What the person says of something that is there: other words, an answer, a sign.

use std::io;

use super::reader::Reader;
use super::{Handed, blocks_of, first_line, telling};
use crate::agui::event::Message;
use crate::inbox::post::{By, Post, PostId, What};
use crate::session::block::Block;

impl Reader<'_> {
    /// Other words for a post, to those that have the first ones.
    pub(super) fn edited(
        &self,
        post: &Post,
        (of, message): (&PostId, &Message),
    ) -> io::Result<Vec<Handed>> {
        let Some(first) = self.chat.one(of)? else {
            return Ok(Vec::new());
        };
        let before = first_line(&first.say());
        let mut content = vec![Block::text(format!(
            "I have changed what I wrote (\"{before}\"). It says now:"
        ))];
        content.extend(blocks_of(message));
        let hearers = self.hearers(&first).into_iter();
        let hearers =
            hearers.filter(|session| !self.has_not(session, of) && self.has_not(session, &post.id));
        Ok(hearers
            .map(|session| Handed::Words {
                session,
                order: telling(&post.id),
                content: content.clone(),
            })
            .collect())
    }

    pub(super) fn answer(&self, post: &Post) -> Vec<Handed> {
        let What::Resume {
            interrupt_id,
            payload,
            say,
            ..
        } = &post.what
        else {
            return Vec::new();
        };
        let Some(ask) = self.room(|room| room.ask(interrupt_id)).flatten() else {
            return Vec::new();
        };
        let title = &ask.title;
        let otherwise = format!(
            "About your question \"{title}\", which was closed already: I choose \"{say}\". Say what that changes in what you have done since."
        );
        vec![Handed::Answer {
            session: ask.from,
            ask: ask.id,
            value: payload.clone(),
            otherwise: vec![Block::text(otherwise)],
        }]
    }

    pub(super) fn sign(&self, post: &Post, (of, sign): (&PostId, &str)) -> io::Result<Vec<Handed>> {
        let Some(first) = self.chat.one(of)?.filter(|_| !sign.is_empty()) else {
            return Ok(Vec::new());
        };
        let By::Agent { session, .. } = &first.by else {
            return Ok(Vec::new());
        };
        let (said, session) = (first_line(&first.say()), session.clone());
        let aside = Handed::Aside {
            order: telling(&post.id),
            text: format!("The user has marked your words \"{said}\" with: {sign}"),
            session,
        };
        let is_new = |one: &Handed| self.has_not(one.session(), &post.id);
        Ok(Some(aside).filter(is_new).into_iter().collect())
    }

    /// The other words for the post `of` that who has the first ones has still to hear.
    pub(super) fn change_of(&self, of: &PostId) -> io::Result<Option<(Post, Vec<Handed>)>> {
        let changed = self.room(|room| room.changed(of)).flatten();
        changed.map_or(Ok(None), |changed| super::of(self.chat, &changed))
    }

    /// `post` with what every session has still to hear of it.
    pub(super) fn heard(&self, post: Post) -> io::Result<Option<(Post, Vec<Handed>)>> {
        match &post.what {
            What::Taken { of } => self.change_of(of),
            _ => Ok(Some((self.all(&post)?, post)).map(|(all, post)| (post, all))),
        }
    }

    /// What every session has still to hear of `post`.
    pub(super) fn all(&self, post: &Post) -> io::Result<Vec<Handed>> {
        match &post.what {
            What::Message { .. } => self.message(post),
            What::Resume { .. } => Ok(self.answer(post)),
            What::Edited { of, message } => self.edited(post, (of, message)),
            What::Sign { of, sign } => self.sign(post, (of, sign)),
            _ => Ok(Vec::new()),
        }
    }
}
