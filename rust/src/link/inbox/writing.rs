//! What the person writes in the inbox from a surface. Each call makes one post under an id that the
//! surface may choose, so that a call sent twice has one effect.

mod answer;
mod names;
mod review;

use std::sync::Arc;
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};

use super::calls::{now, one};
use crate::agui::event::Role;
use crate::inbox::chat::Chat;
use crate::inbox::post::{By, Kept, Post, PostId, Quote, RoomId, What};
use crate::inbox::scribe::message;
use crate::link::{Links, roster};
use crate::model::api::{ApiError, Reply};
use crate::model::pool;
use crate::session::block::Block;
use crate::session::ids::{ItemId, SessionId};

/// The longest id that a surface may give.
const ID_MAX: usize = 64;

/// So long it may take until a machine has told the others of a session that it opened.
const TOLD: Duration = Duration::from_secs(3);

/// What is said of a post.
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Says {
    Answer,
    /// A plan was looked through.
    Review,
    Sign,
    Edit,
    Later,
    Remove,
}

/// What is written.
pub(super) enum Written {
    Message(RoomId),
    About(PostId, Says),
    /// The conversation was seen up to there.
    Read,
    /// A conversation is made, or kept in another way.
    Room,
}

impl Written {
    /// `parts` is the path after `inbox`.
    pub(super) fn of(parts: &[&str]) -> Option<Self> {
        Some(match parts {
            ["read"] => Self::Read,
            ["rooms"] => Self::Room,
            [room] => Self::Message(RoomId::from(*room)),
            [_, post, says] => Self::About(
                PostId::from(*post),
                serde_json::from_value(json!(says)).ok()?,
            ),
            _ => return None,
        })
    }
}

/// The body of any of these calls.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Given {
    id: Option<String>,
    /// The surface.
    at: String,
    text: Option<String>,
    content: Vec<Block>,
    thread: Option<PostId>,
    quotes: Vec<Quote>,
    to: Vec<SessionId>,
    value: Option<Value>,
    go: Option<bool>,
    sign: Option<String>,
    until_ms: Option<u64>,
    room: Option<RoomId>,
    kept: Option<Change>,
}

/// How a conversation is to be kept from now on; what is not named stays.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Change {
    title: Option<String>,
    members: Option<Vec<SessionId>>,
    loud: Option<crate::inbox::post::Loud>,
    pinned: Option<bool>,
    archived: Option<bool>,
}

impl Change {
    fn of(self, held: Kept) -> Kept {
        let title = self.title.map(|title| title.trim().to_owned());
        Kept {
            // An empty one gives it back the name that its agent gave it.
            title: title.or(held.title).filter(|title| !title.is_empty()),
            members: self.members.unwrap_or(held.members),
            loud: self.loud.unwrap_or(held.loud),
            pinned: self.pinned.unwrap_or(held.pinned),
            archived: self.archived.unwrap_or(held.archived),
        }
    }
}

fn wrong(why: &str) -> ApiError {
    ApiError::invalid(why)
}

/// The id that a surface gave.
fn given_id(id: &str) -> Result<PostId, ApiError> {
    let is_plain = |c: char| c.is_ascii_alphanumeric() || c == '-';
    let is_right = !id.is_empty() && id.len() <= ID_MAX && id.chars().all(is_plain);
    let id = is_right.then(|| PostId::from(id));
    id.ok_or_else(|| wrong("An id is up to 64 letters, digits and hyphens."))
}

impl Given {
    fn id(&self) -> Result<PostId, ApiError> {
        let fresh = || Ok(PostId(ItemId::fresh().0));
        self.id.as_deref().map_or_else(fresh, given_id)
    }

    fn content(&mut self) -> Result<Vec<Block>, ApiError> {
        let mut content = std::mem::take(&mut self.content);
        let text = self.text.take().filter(|text| !text.trim().is_empty());
        content.extend(text.map(Block::text));
        let some = (!content.is_empty()).then_some(content);
        some.ok_or_else(|| wrong("There is nothing in it."))
    }

    fn post(&self, id: PostId, room: RoomId, what: What) -> Post {
        let by = By::You {
            at: self.at.clone(),
        };
        Post::new(id, room, now(), by, what)
    }

    fn message(mut self, chat: &Chat, room: RoomId) -> Result<Post, ApiError> {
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
        names::addressed(post, chat)
    }

    fn edit(mut self, chat: &Chat, of: PostId) -> Result<Post, ApiError> {
        let first = one(chat, &of)?;
        let is_yours = matches!(first.by, By::You { .. });
        if !is_yours || !matches!(first.what, What::Message { .. }) {
            return Err(wrong("Only what you wrote can be changed."));
        }
        let content = self.content()?;
        let message = message(&of, Role::User, &content);
        Ok(self.post(self.id()?, first.room, What::Edited { of, message }))
    }

    /// Something about another post.
    fn about(self, chat: &Chat, of: PostId, says: Says) -> Result<Post, ApiError> {
        let room = one(chat, &of)?.room;
        let what = match says {
            Says::Edit => return self.edit(chat, of),
            Says::Answer | Says::Review => return self.answer(chat, &of),
            Says::Sign => What::Sign {
                of,
                sign: self.sign.clone().unwrap_or_default(),
            },
            Says::Later => What::Later {
                of,
                until_ms: self.until_ms.unwrap_or_default(),
            },
            Says::Remove => What::Removed { of },
        };
        Ok(self.post(self.id()?, room, what))
    }

    fn read(self, chat: &Chat) -> Result<Post, ApiError> {
        let room = self.room.clone();
        let room = room.ok_or_else(|| wrong("Name the conversation as `room`."))?;
        let upto = chat.room(&room, crate::inbox::room::Room::upto);
        let upto = upto.ok_or_else(|| wrong("There is no such conversation."))?;
        Ok(self.post(self.id()?, room, What::Read { upto }))
    }

    fn room(mut self, chat: &Chat) -> Result<Post, ApiError> {
        let id = self.id()?;
        let change = self.kept.take().unwrap_or_default();
        let room = self.room.take();
        let held = room
            .as_ref()
            .map(|room| chat.room(room, crate::inbox::room::Room::kept));
        let held = match held {
            Some(None) => return Err(wrong("There is no such conversation.")),
            held => held.flatten().unwrap_or_default(),
        };
        let kept = change.of(held);
        let room = room.unwrap_or_else(|| RoomId::of_group(&id.0));
        if room.is_group() && (kept.members.is_empty() || kept.title.is_none()) {
            return Err(wrong(
                "A group has a `title` and at least one of `members`.",
            ));
        }
        Ok(self.post(id, room, What::Room { room: kept }))
    }
}

/// The posts that `body` makes, the one that it is about first.
fn made(chat: &Chat, written: Written, body: Value) -> Result<Vec<Post>, ApiError> {
    let given = Given::deserialize(body).map_err(|error| wrong(&error.to_string()))?;
    let post = match written {
        Written::About(of, Says::Review) => return given.review(chat, &of),
        Written::About(of, says) => given.about(chat, of, says),
        Written::Message(room) => given.message(chat, room),
        Written::Read => given.read(chat),
        Written::Room => given.room(chat),
    };
    Ok(vec![post?])
}

impl Links {
    /// Whether somebody is in the conversation who can be written to: a session of the fleet.
    fn has_somebody(&self, chat: &Chat, room: &RoomId) -> bool {
        let is_there = chat.room(room, |_| ()).is_some();
        let named = |machine: &roster::Machine| {
            let mut teams = machine.is.teams.iter();
            teams.any(|team| team.opened.id.as_str() == room.0)
        };
        let has = || self.has_here(&SessionId(room.0.clone()));
        is_there || has() || roster::of(&self.machines()).iter().any(named)
    }

    /// The same, where one that was opened a moment ago may still have to be told of.
    async fn finds_somebody(&self, chat: &Chat, room: &RoomId) -> bool {
        let mut news = self.news.changes();
        let finds = async {
            while !self.has_somebody(chat, room) {
                let _ = news.changed().await;
            }
        };
        tokio::time::timeout(TOLD, finds).await.is_ok()
    }

    pub(super) async fn writes_down(
        &self,
        chat: Arc<Chat>,
        written: Written,
        body: Value,
    ) -> Reply {
        if let Written::Message(room) = &written
            && !self.finds_somebody(&chat, room).await
        {
            return Err(ApiError::not_found(
                "No session of this fleet is called that.",
            ));
        }
        pool::blocking(move || {
            let posts = made(&chat, written, body)?;
            let told = posts
                .first()
                .map(|post| json!({ "id": post.id, "room": post.room, "at_ms": post.at_ms }));
            let told = told.unwrap_or_default();
            chat.post(posts)?;
            Ok(told)
        })
        .await
    }
}
