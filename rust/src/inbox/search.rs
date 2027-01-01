//! What was said somewhere, found by its words. The books are read through from the disk: the
//! machine keeps no index of them, and a year of talk is some hundred megabytes.

use std::collections::HashSet;
use std::fs::File;
use std::io::{self, BufRead as _, BufReader};
use std::path::Path;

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

/// The posts of the book at `path` that `is_it` says.
fn read_through(path: &Path, is_it: impl Fn(&Post) -> bool) -> io::Result<Vec<Post>> {
    let mut found = Vec::new();
    for line in there(File::open(path))?
        .map(BufReader::new)
        .into_iter()
        .flat_map(|book| book.split(b'\n'))
    {
        let post = serde_json::from_slice::<Post>(&line?).ok();
        found.extend(post.filter(&is_it));
    }
    Ok(found)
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
        let mut found: Vec<Post> = Vec::new();
        for path in self.paths() {
            let is_it = |post: &Post| wanted.is_it(&words, &shown, post);
            found.extend(read_through(&path, is_it)?);
        }
        found.sort_by(|a, b| (b.at_ms, &b.id).cmp(&(a.at_ms, &a.id)));
        found.dedup_by(|a, b| a.id == b.id);
        found.truncate(MOST);
        Ok(found)
    }
}
