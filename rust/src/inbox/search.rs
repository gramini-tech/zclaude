//! What was said somewhere, found by its words. The books are read through from the disk: the
//! machine keeps no index of them, and a year of talk is some hundred megabytes.

mod lines;

use std::collections::{BTreeMap, HashSet};
use std::fs::File;
use std::io;

use self::lines::{FromTheEnd, Holds, at_ms, lines};
use super::channels::Channel;
use super::chat::Chat;
use super::post::{By, Post, PostId, RoomId, Source, What};
use crate::model::store::there;
use crate::session::block::Block;

/// As many are found; the newest come first.
const MOST: usize = 100;

/// What is looked for. What is not named does not matter.
#[derive(Debug, Clone, Default)]
pub struct Wanted {
    /// Each of them has to be in it.
    pub words: String,
    /// `you`, or a session.
    pub by: Option<String>,
    pub room: Option<RoomId>,
    /// `question`, `picture`, `file` or `paper`.
    pub has: Option<String>,
}

impl Wanted {
    fn is_by(&self, by: &By) -> bool {
        self.by.as_deref().is_none_or(|name| match by {
            By::You { .. } => name == "you",
            By::Agent { session, .. } => session.as_str() == name,
            By::Harness => false,
        })
    }

    fn has(&self, post: &Post) -> bool {
        let Some(has) = &self.has else { return true };
        let is_file = |quote: &super::post::Quote| matches!(quote.of, Source::File { .. });
        match (has.as_str(), &post.what) {
            ("question", What::Interrupt { .. }) | ("paper", What::Paper { .. }) => true,
            ("picture", _) => post
                .blocks()
                .iter()
                .any(|block| matches!(block, Block::Image { .. })),
            ("file", _) => {
                let mut blocks = post.blocks().into_iter();
                blocks.any(|block| matches!(block, Block::File { .. }))
                    || post.quotes.iter().any(is_file)
            }
            _ => false,
        }
    }

    /// `shown`: what the channel shows that is looked through.
    fn is_it(&self, words: &[String], shown: &HashSet<PostId>, post: &Post) -> bool {
        let is_there = |room: &RoomId| *room == post.room || shown.contains(&post.id);
        let is_there = self.room.as_ref().is_none_or(is_there);
        if !is_there || !post.is_shown() || !self.is_by(&post.by) || !self.has(post) {
            return false;
        }
        let says = post.say().to_lowercase();
        words.iter().all(|word| says.contains(word.as_str()))
    }
}

/// The newest posts that were found so far, by when they were written.
#[derive(Default)]
struct Newest(BTreeMap<(u64, PostId), Post>);

impl Newest {
    /// Whether a post written at `at_ms` is older than all that there is room for.
    fn is_past(&self, at_ms: u64) -> bool {
        let oldest = self.0.first_key_value().map(|((at, _), _)| *at);
        self.0.len() == MOST && oldest.is_some_and(|oldest| at_ms < oldest)
    }

    fn take(&mut self, post: Post) {
        self.0.insert((post.at_ms, post.id.clone()), post);
        if self.0.len() > MOST {
            self.0.pop_first();
        }
    }

    /// Take the posts of `book` that `is_it` says, where a line `holds` what they have to.
    fn read(&mut self, book: File, holds: &Holds, is_it: impl Fn(&Post) -> bool) -> io::Result<()> {
        for piece in FromTheEnd::of(book)? {
            let piece = piece?;
            if !holds.is_in(&piece) {
                continue;
            }
            for line in lines(&piece) {
                let is_past = at_ms(line).is_some_and(|at| self.is_past(at));
                if is_past || !holds.is_in(line) {
                    continue;
                }
                let post = serde_json::from_slice::<Post>(line).ok();
                if let Some(post) = post.filter(&is_it) {
                    self.take(post);
                }
            }
        }
        Ok(())
    }
}

impl Chat {
    /// The newest posts that are what is `wanted`.
    ///
    /// # Errors
    ///
    /// The disk does not give them.
    pub fn search(&self, wanted: &Wanted) -> io::Result<Vec<Post>> {
        let words = wanted.words.to_lowercase();
        let words: Vec<String> = words.split_whitespace().map(ToOwned::to_owned).collect();
        let channel = wanted.room.as_ref().and_then(Channel::of);
        let shown = channel.map(|channel| self.stand_in(channel));
        let shown = shown.unwrap_or_default();
        let is_it = |post: &Post| wanted.is_it(&words, &shown, post);
        let newest = self.newest(&Holds::of(&words), is_it)?;
        Ok(newest.0.into_values().rev().collect())
    }

    fn newest(&self, holds: &Holds, is_it: impl Fn(&Post) -> bool) -> io::Result<Newest> {
        let paths = self.paths().into_iter();
        paths
            .map(File::open)
            .try_fold(Newest::default(), |mut newest, book| {
                let read = |book| newest.read(book, holds, &is_it);
                there(book)?.map_or(Ok(()), read)?;
                Ok(newest)
            })
    }
}
