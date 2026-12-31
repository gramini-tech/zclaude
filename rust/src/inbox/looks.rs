//! What a surface shows of the inbox: the list, a conversation, what happened meanwhile.

use std::io;

use serde::Serialize;

use super::chat::Chat;
use super::post::{Post, PostId, RoomId, What};
use super::room::Room;
use super::room::heads::{Head, Missed};
use super::room::looks::About;

/// One post as it is seen now.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Shown {
    #[serde(flatten)]
    pub post: Post,
    pub about: About,
}

impl Chat {
    /// Every conversation as a list shows it.
    #[must_use]
    pub fn heads(&self, now: u64) -> Vec<(RoomId, Head)> {
        let books = self.books();
        let heads = books.rooms.iter();
        heads
            .map(|(id, room)| (id.clone(), room.head(now)))
            .collect()
    }

    /// What happened after `at` in each conversation where something did, the newest first.
    #[must_use]
    pub fn since_then(&self, at: u64, now: u64) -> Vec<Missed> {
        let books = self.books();
        let missed = books.rooms.iter();
        let missed = missed.filter_map(|(id, room)| room.missed(id, at, now));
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
        let Some(room) = books.rooms.get(id) else {
            return Ok(Vec::new());
        };
        let mut shown = Vec::new();
        for (id, place, edited) in room.seen(after) {
            let Some(mut post) = books.at(&place)? else {
                continue;
            };
            let edited = edited.map(|place| books.at(&place)).transpose()?.flatten();
            if let Some(What::Edited { message, .. }) = edited.map(|post| post.what) {
                post.what = What::Message { message };
            }
            let about = room.about(&id, now);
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
