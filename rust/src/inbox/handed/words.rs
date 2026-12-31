//! What is said by now: the words of a message, and the comments on a plan with their passages.

use std::io;

use super::reader::Reader;
use super::{Block, blocks_of, first_line, short};
use crate::agui::event::Message;
use crate::inbox::post::{Post, PostId, Quote, What};

/// The passage as a comment names it.
fn passage(quote: &Quote) -> String {
    let text = first_line(&quote.text);
    match quote.lines {
        Some((from, to)) if from != to => format!("lines {from} to {to}, \"{text}\": "),
        Some((line, _)) => format!("line {line}, \"{text}\": "),
        None => format!("\"{text}\": "),
    }
}

impl Reader<'_> {
    /// The words of `post`, or those that took their place.
    pub(super) fn words_now(&self, post: &Post) -> io::Result<Message> {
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

    pub(super) fn blocks_now(&self, post: &Post) -> io::Result<Vec<Block>> {
        self.words_now(post).map(|words| blocks_of(&words))
    }

    fn comment(&self, id: &PostId) -> io::Result<String> {
        let comment = self.chat.one(id)?;
        let words = comment.as_ref().map(|comment| self.words_now(comment));
        let words = words.transpose()?.unwrap_or_default().words();
        let quote = comment.as_ref().and_then(|comment| comment.quotes.first());
        let about = quote.map(passage).unwrap_or_default();
        Ok(format!("- [{}] {about}{words}", short(id)))
    }

    /// The comments on the plan `of` that its agent has not got, each on a line.
    ///
    /// # Errors
    ///
    /// The disk does not give them.
    pub fn comments(&self, of: &PostId) -> io::Result<String> {
        let unsent = self.room(|room| room.unsent(of)).unwrap_or_default();
        let lines = unsent.iter().map(|id| self.comment(id));
        let lines = lines.collect::<io::Result<Vec<String>>>()?;
        Ok(lines.join("\n"))
    }
}
