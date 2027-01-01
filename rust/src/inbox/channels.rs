//! Channels: conversations that are there in every fleet and belong to no session. In three of them
//! somebody writes; the others show what stands in the conversations already, chosen by code.

use std::collections::{BTreeMap, HashSet};
use std::io;

use super::books::Books;
use super::chat::Chat;
use super::handed::short;
use super::post::{By, Post, PostId, RoomId, Upto};
use super::room::Room;
use super::room::heads::{Head, Last};
use super::room::seen::Seen;

/// What an agent is told of each list as it begins: some 600 tokens.
const TOLD_MAX: usize = 2000;
/// As much of one message of the person's to everybody.
const WORDS_MAX: usize = 600;

/// A channel, by what it is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Channel {
    /// The person's words to every main agent.
    All,
    /// What one agent learned and others need.
    Memory,
    /// What an agent leaves for the person to look at when they have time.
    UserNotes,
    /// What the person answered, approved and sent back.
    Decisions,
    /// The newest version of each paper.
    Papers,
    /// What failed or stands still.
    Trouble,
}

impl Channel {
    pub const EVERY: [Self; 6] = [
        Self::All,
        Self::Memory,
        Self::UserNotes,
        Self::Decisions,
        Self::Papers,
        Self::Trouble,
    ];

    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Memory => "memory",
            Self::UserNotes => "user-notes",
            Self::Decisions => "decisions",
            Self::Papers => "papers",
            Self::Trouble => "trouble",
        }
    }

    #[must_use]
    pub fn called(name: &str) -> Option<Self> {
        Self::EVERY.into_iter().find(|one| one.name() == name)
    }

    /// The channel whose conversation `room` is, if it is one's.
    #[must_use]
    pub fn of(room: &RoomId) -> Option<Self> {
        Self::called(&room.0)
    }

    #[must_use]
    pub fn room(self) -> RoomId {
        RoomId::from(self.name())
    }

    /// Whether it shows what stands in other conversations.
    #[must_use]
    pub const fn is_view(self) -> bool {
        matches!(self, Self::Decisions | Self::Papers | Self::Trouble)
    }

    /// Whether what is left there is a note, with a title.
    #[must_use]
    pub const fn takes_notes(self) -> bool {
        matches!(self, Self::Memory | Self::UserNotes)
    }
}

/// Something in a channel, with the conversation that it stands in.
pub(super) struct Entry<'a> {
    pub room: &'a Room,
    pub seen: Seen,
}

impl Books {
    /// What is to be seen in `channel` from `after` on, in its order.
    pub(super) fn entries(&self, channel: Channel, after: u64) -> Vec<Entry<'_>> {
        let own = channel.room();
        let of = |(id, room): (&RoomId, &'_ Room)| {
            if *id == own {
                room.seen(after)
            } else if channel.is_view() {
                room.seen_in(channel, after)
            } else {
                Vec::new()
            }
        };
        let rooms = self.rooms.iter();
        let mut all: Vec<Entry<'_>> = rooms
            .flat_map(|(id, room)| {
                let seen = of((id, room)).into_iter();
                seen.map(move |seen| Entry { room, seen })
            })
            .collect();
        all.sort_by(|a, b| (a.seen.at_ms, &a.seen.id).cmp(&(b.seen.at_ms, &b.seen.id)));
        all
    }

    /// Whether the person has still to see `entry` of the channel whose own conversation is `own`.
    pub(super) fn is_unread(entry: &Entry<'_>, own: Option<&Room>, now: u64) -> bool {
        // What stands in the conversation itself goes by its own marks alone.
        let other = own.filter(|own| !std::ptr::eq(*own, entry.room));
        let is_seen = other.is_some_and(|own| own.has_read(&entry.seen.place));
        !is_seen && entry.room.is_unseen(&entry.seen.id, now)
    }

    /// The channel as a list shows it. It is never put away.
    fn channel(&self, channel: Channel, now: u64) -> Head {
        let own = self.rooms.get(&channel.room());
        let entries = self.entries(channel, 0);
        let unread = entries
            .iter()
            .filter(|entry| Self::is_unread(entry, own, now));
        let last = entries.last().and_then(|entry| {
            let post = self.at(&entry.seen.place).ok().flatten()?;
            Some(Last::of(&post))
        });
        Head {
            title: channel.name().to_owned(),
            agent: None,
            kept: super::post::Kept {
                archived: false,
                ..own.map(Room::kept).unwrap_or_default()
            },
            unread: unread.count(),
            open: Vec::new(),
            owed_ms: None,
            notes: own.map_or(0, |own| own.notes().count()),
            last,
        }
    }

    pub(super) fn head(&self, id: &RoomId, now: u64) -> Option<Head> {
        match Channel::of(id) {
            Some(channel) => Some(self.channel(channel, now)),
            None => self.rooms.get(id).map(|room| room.head(now)),
        }
    }

    /// How far all of it is known here: what the person has seen once they have seen `id`.
    fn upto(&self, id: &RoomId) -> Option<Vec<Upto>> {
        if Channel::of(id).is_none() {
            return self.rooms.get(id).map(Room::upto);
        }
        let books = self.all.iter().filter(|(_, book)| !book.is_empty());
        let upto =
            books.map(|(writer, book)| Upto(writer.machine.clone(), writer.born, book.len()));
        Some(upto.collect())
    }

    /// The notes of `channel` that count, the newest first.
    fn notes(&self, channel: Channel) -> Vec<(PostId, String)> {
        let room = self.rooms.get(&channel.room());
        let notes = room.into_iter().flat_map(Room::notes);
        notes
            .map(|(id, title)| (id.clone(), title.to_owned()))
            .collect()
    }
}

/// As many of `all` as an agent is told at once, in their order, each by what it is called by.
fn told(all: impl Iterator<Item = (PostId, String)>) -> BTreeMap<String, String> {
    let mut left = TOLD_MAX;
    let fits = all.map_while(|(id, text)| {
        left = left.checked_sub(text.len())?;
        Some((short(&id), text))
    });
    fits.collect()
}

fn cut(text: &str) -> String {
    let at = text.floor_char_boundary(WORDS_MAX);
    let cut = text.get(..at).unwrap_or_default();
    let more = if at < text.len() { " …" } else { "" };
    format!("{}{more}", cut.trim())
}

impl Chat {
    /// A conversation or a channel as a list shows it, and how far it is known here.
    #[must_use]
    pub fn head(&self, id: &RoomId, now: u64) -> Option<(Head, Vec<Upto>)> {
        let books = self.books();
        books.head(id, now).zip(books.upto(id))
    }

    /// How far `id` is known here.
    #[must_use]
    pub fn upto(&self, id: &RoomId) -> Option<Vec<Upto>> {
        self.books().upto(id)
    }

    /// The titles of what agents keep for each other: first those that name one of `near`, then the
    /// newest.
    #[must_use]
    pub fn titles(&self, near: &[String]) -> BTreeMap<String, String> {
        let mut notes = self.books().notes(Channel::Memory);
        let is_far = |(_, title): &(PostId, String)| {
            let title = title.to_lowercase();
            !near.iter().any(|name| title.contains(&name.to_lowercase()))
        };
        notes.sort_by_key(is_far);
        told(notes.into_iter())
    }

    /// What the person has said to every agent and named nobody in, the newest first. It holds until
    /// they take it back.
    ///
    /// # Errors
    ///
    /// The disk does not give it.
    pub fn said_to_all(&self) -> io::Result<BTreeMap<String, String>> {
        let books = self.books();
        let mut all = Vec::new();
        for entry in books.entries(Channel::All, 0).iter().rev() {
            let post = books.as_it_is_now(&entry.seen)?;
            let is_to_all = |post: &Post| {
                let is_yours = matches!(post.by, By::You { .. });
                is_yours && post.to.is_empty() && post.thread.is_none()
            };
            let post = post.filter(is_to_all);
            all.extend(post.map(|post| (post.id.clone(), cut(&post.say()))));
        }
        Ok(told(all.into_iter()))
    }

    /// The posts that `channel` shows.
    #[must_use]
    pub fn stand_in(&self, channel: Channel) -> HashSet<PostId> {
        let books = self.books();
        let entries = books.entries(channel, 0).into_iter();
        entries.map(|entry| entry.seen.id).collect()
    }

    /// The note whose id begins with `start`.
    #[must_use]
    pub fn note(&self, channel: Channel, start: &str) -> Option<PostId> {
        let start = start.trim_matches(['[', ']', ' ']);
        let notes = self.books().notes(channel).into_iter();
        let mut named = notes.filter(|(id, _)| !start.is_empty() && id.0.starts_with(start));
        named.next().map(|(id, _)| id)
    }
}
