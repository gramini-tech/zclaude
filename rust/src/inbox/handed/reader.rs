//! What a message says to the sessions that are to hear it, with what it refers to.

use std::io;

use super::{Handed, blocks_of, first_line, telling};
use crate::agui::event::Message;
use crate::inbox::chat::Chat;
use crate::inbox::post::{Post, PostId, Quote, RoomId, Source, What};
use crate::inbox::room::Room;
use crate::session::block::Block;
use crate::session::ids::SessionId;

fn named(source: &Source) -> String {
    match source {
        Source::Post { .. } => "what was said".to_owned(),
        Source::File { path } => format!("`{path}`"),
        Source::Diff { path } => format!("the change of `{path}`"),
        Source::Output { name } => format!("the output of `{name}`"),
        Source::Other(_) => "this".to_owned(),
    }
}

fn quoted(quote: &Quote) -> String {
    let lines = quote.lines.map(|(from, to)| {
        if from == to {
            format!(", line {from}")
        } else {
            format!(", lines {from} to {to}")
        }
    });
    let text: Vec<String> = quote.text.lines().map(|line| format!("> {line}")).collect();
    let (of, lines) = (named(&quote.of), lines.unwrap_or_default());
    format!("About {of}{lines}:\n{}", text.join("\n"))
}

/// Reads what a post refers to.
pub(super) struct Reader<'a> {
    pub chat: &'a Chat,
    pub id: RoomId,
}

impl Reader<'_> {
    pub fn room<T>(&self, read: impl FnOnce(&Room) -> T) -> Option<T> {
        self.chat.room(&self.id, read)
    }

    /// Who hears `post`: the ones that it names, else the one that listens.
    pub fn hearers(&self, post: &Post) -> Vec<SessionId> {
        if !post.to.is_empty() {
            return post.to.clone();
        }
        let listener = self.room(|room| room.listener(&self.id)).flatten();
        // The conversation of a session that has not begun yet is called like it.
        let named = (!self.id.is_group()).then(|| SessionId(self.id.0.clone()));
        listener.or(named).into_iter().collect()
    }

    pub fn has_not(&self, session: &SessionId, id: &PostId) -> bool {
        let has = self.room(|room| room.is_taken_by(id, session));
        !has.unwrap_or(false)
    }

    /// What stands ahead of the words: where they belong, and what they are about.
    pub fn about(&self, post: &Post) -> io::Result<Vec<Block>> {
        let mut said = Vec::new();
        if self.id.is_group() {
            let title = self.room(|room| room.kept().title).flatten();
            let title = title.as_deref().unwrap_or("a group");
            said.push(format!("In \"{title}\", where several of you are:"));
        }
        if let Some(thread) = &post.thread
            && let Some(first) = self.chat.one(thread)?
        {
            said.push(format!("In reply to \"{}\":", first_line(&first.say())));
        }
        said.extend(post.quotes.iter().map(quoted));
        let said = (!said.is_empty()).then(|| said.join("\n\n"));
        Ok(said.map(Block::text).into_iter().collect())
    }

    pub fn message(&self, post: &Post) -> io::Result<Vec<Handed>> {
        let mut content = self.about(post)?;
        content.extend(blocks_of(&self.words_now(post)?));
        let hearers = self.hearers(post);
        let mut handed: Vec<Handed> = hearers
            .iter()
            .filter(|session| self.has_not(session, &post.id))
            .map(|session| Handed::Words {
                session: session.clone(),
                order: post.id.0.clone(),
                content: content.clone(),
            })
            .collect();
        let members = self.room(|room| room.kept().members);
        let others = members.unwrap_or_default().into_iter();
        let others = others.filter(|one| !hearers.contains(one) && self.has_not(one, &post.id));
        let said = post.say();
        handed.extend(others.map(|session| Handed::Aside {
            session,
            order: telling(&post.id),
            text: format!("The user to others in your group, not to you: {said}"),
        }));
        Ok(handed)
    }

    /// The words of `post`, or those that took their place.
    pub fn words_now(&self, post: &Post) -> io::Result<Message> {
        let place = self.room(|room| room.edited(&post.id)).flatten();
        let edited = place.map(|place| self.chat.at(&place)).transpose()?;
        let what = edited
            .flatten()
            .map_or_else(|| post.what.clone(), |post| post.what);
        Ok(match what {
            What::Edited { message, .. } | What::Message { message } => message,
            _ => Message::default(),
        })
    }
}
