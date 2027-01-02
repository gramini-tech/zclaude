//! What agents noted, what the person decided and the papers, found by words. An agent asks it, so
//! one that has most of the words is found too.

use std::cmp::Reverse;
use std::io;

use super::books::Books;
use super::channels::{Channel, Entry};
use super::chat::Chat;
use super::post::{By, How, Post, What};
use super::room::asks::Settled;
use super::room::looks::About;
use super::room::named::Began;
use crate::model::time::span;

/// As many are told; the best come first.
const MOST: usize = 8;
/// As much of one.
const SHOWN_MAX: usize = 1200;
/// Where an agent looks unless it names one.
const LOOKS: [Channel; 4] = [
    Channel::Memory,
    Channel::UserNotes,
    Channel::Decisions,
    Channel::Papers,
];

/// Something that was found.
#[derive(Debug, Clone)]
pub struct Found {
    pub channel: Channel,
    pub post: Post,
    about: About,
    /// The session that said it, where that is known here.
    pub from: Option<Began>,
}

impl Found {
    fn about(&self) -> String {
        match (&self.about.question, &self.about.became) {
            (Some(Settled::Answered(said) | Settled::Changed { now: said, .. }), _) => {
                format!("The user answered: {}", said.say)
            }
            (_, Some((version, How::Done))) => format!("The user approved version {version}."),
            (_, Some((version, How::Not(why)))) => {
                format!("The user sent version {version} back: {why}")
            }
            _ => String::new(),
        }
    }

    /// What it says, with what came of it.
    fn words(&self) -> String {
        let more = match &self.post.what {
            What::Paper { summary, path, .. } => format!("{summary}\n({path})"),
            _ => String::new(),
        };
        let parts = [self.post.say(), more, self.about()];
        let parts = parts.iter().map(|part| part.trim());
        let parts: Vec<&str> = parts.filter(|part| !part.is_empty()).collect();
        parts.join("\n")
    }

    /// How many of `words` are in it.
    fn has(&self, words: &[String]) -> usize {
        let says = self.words().to_lowercase();
        words.iter().filter(|word| says.contains(*word)).count()
    }

    /// For an agent to read. `who`: what the one that said it is called.
    #[must_use]
    pub fn told(&self, who: &str, now_ms: u64) -> String {
        let words = self.words();
        let at = words.floor_char_boundary(SHOWN_MAX);
        let more = if at < words.len() { " …" } else { "" };
        let words = words.get(..at).unwrap_or_default();
        let ago = span(now_ms.saturating_sub(self.post.at_ms));
        let project = self.from.as_ref().and_then(|from| from.project.as_ref());
        let project = project.map_or_else(String::new, |project| format!(" in {project}"));
        let id = super::handed::short(&self.post.id);
        let channel = self.channel.name();
        format!("[{id}] #{channel}, {who}{project}, {ago} ago:\n{words}{more}")
    }
}

/// What stands in `channel` and no newer version stands for.
fn standing(books: &Books, channel: Channel) -> io::Result<Vec<Found>> {
    let mut found = Vec::new();
    for Entry { room, seen } in &books.entries(channel, 0) {
        let about = room.about(&seen.id, 0);
        if about.next.is_some() {
            continue;
        }
        let post = books.as_it_is_now(seen)?;
        found.extend(post.map(|post| Found {
            channel,
            post,
            about,
            from: None,
        }));
    }
    Ok(found)
}

/// Those that have the most of `words`, the newest of equal ones first; without words the newest.
fn best(found: Vec<Found>, words: &[String]) -> Vec<Found> {
    let mut found: Vec<(usize, Found)> = found
        .into_iter()
        .map(|one| (one.has(words), one))
        .filter(|(has, _)| words.is_empty() || *has > 0)
        .collect();
    found.sort_by_cached_key(|(has, one)| Reverse((*has, one.post.at_ms, one.post.id.clone())));
    // A paper that was decided on stands in two channels: once is enough.
    found.dedup_by(|(_, a), (_, b)| a.post.id == b.post.id);
    found.truncate(MOST);
    found.into_iter().map(|(_, one)| one).collect()
}

impl Chat {
    /// What has the most of `words` in `channel`, or in all where agents look; without words the
    /// newest.
    ///
    /// # Errors
    ///
    /// The disk does not give it.
    pub fn recall(&self, words: &str, channel: Option<Channel>) -> io::Result<Vec<Found>> {
        let words = words.to_lowercase();
        let words: Vec<String> = words.split_whitespace().map(ToOwned::to_owned).collect();
        let books = self.books();
        let channels = channel.map_or_else(|| LOOKS.to_vec(), |one| vec![one]);
        let found = channels.into_iter().map(|one| standing(&books, one));
        let found: Vec<Vec<Found>> = found.collect::<io::Result<_>>()?;
        let mut best = best(found.concat(), &words);
        for one in &mut best {
            if let By::Agent { session, .. } = &one.post.by {
                let mut rooms = books.rooms.values();
                one.from = rooms.find_map(|room| room.began_by(session).cloned());
            }
        }
        drop(books);
        Ok(best)
    }
}
