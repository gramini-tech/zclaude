//! What a surface shows of the inbox: the list, a conversation, what happened meanwhile.

use std::io;

use serde::Serialize;

use super::books::Books;
use super::channels::{Channel, Entry};
use super::chat::Chat;
use super::post::{Post, PostId, RoomId, What};
use super::room::Room;
use super::room::heads::{Head, Missed};
use super::room::looks::{About, Look};
use super::room::seen::Seen;

/// One post as it is seen now.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Shown {
    #[serde(flatten)]
    pub post: Post,
    pub about: About,
}

impl Books {
    /// A post with the words that it has by now.
    pub(super) fn as_it_is_now(&self, seen: &Seen) -> io::Result<Option<Post>> {
        let Some(mut post) = self.at(&seen.place)? else {
            return Ok(None);
        };
        let edited = seen.edited.as_ref().map(|place| self.at(place));
        let edited = edited.transpose()?.flatten();
        if let Some(What::Edited { message, .. }) = edited.map(|post| post.what) {
            post.what = What::Message { message };
        }
        Ok(Some(post))
    }
}

impl Chat {
    /// Every conversation and channel as a list shows it.
    #[must_use]
    pub fn heads(&self, now: u64) -> Vec<(RoomId, Head)> {
        let books = self.books();
        let rooms = books.rooms.keys().filter(|id| Channel::of(id).is_none());
        let all = Channel::EVERY.map(Channel::room).into_iter();
        let all = all.chain(rooms.cloned());
        all.filter_map(|id| books.head(&id, now).map(|head| (id, head)))
            .collect()
    }

    /// What happened after `at` in each conversation where something did, the newest first.
    #[must_use]
    pub fn since_then(&self, at: u64, now: u64) -> Vec<Missed> {
        let books = self.books();
        let missed = books.rooms.iter();
        let missed = missed.filter_map(|(id, room)| {
            let missed = room.missed(id, at, now)?;
            let name = Channel::of(id).map(|channel| channel.name().to_owned());
            let title = name.unwrap_or(missed.title);
            Some(Missed { title, ..missed })
        });
        let mut missed: Vec<Missed> = missed.collect();
        missed.sort_by_key(|one| std::cmp::Reverse(one.last.as_ref().map(|last| last.at_ms)));
        missed
    }

    /// The posts of a conversation that are to be seen, from `after` on.
    ///
    /// # Errors
    ///
    /// The disk does not give them.
    pub fn shown(&self, id: &RoomId, after: u64, now: u64) -> io::Result<Vec<Shown>> {
        let books = self.books();
        let own = books.rooms.get(id);
        let entries = if let Some(channel) = Channel::of(id) {
            books.entries(channel, after)
        } else {
            let seen = own.map(|room| {
                room.seen(after)
                    .into_iter()
                    .map(|seen| Entry { room, seen })
            });
            seen.into_iter().flatten().collect()
        };
        let mut shown = Vec::new();
        for entry in &entries {
            let Some(post) = books.as_it_is_now(&entry.seen)? else {
                continue;
            };
            let mut about = entry.room.about(&entry.seen.id, now);
            if !Books::is_unread(entry, own, now) {
                about.is.remove(&Look::Unread);
            }
            shown.push(Shown { post, about });
        }
        Ok(shown)
    }

    /// The person's posts that a session has still to get, in every conversation, the oldest first.
    #[must_use]
    pub fn waiting(&self) -> Vec<PostId> {
        let books = self.books();
        let mut waiting: Vec<_> = books.rooms.values().flat_map(Room::waiting).collect();
        waiting.sort();
        waiting.into_iter().map(|(_, id)| id).collect()
    }
}
