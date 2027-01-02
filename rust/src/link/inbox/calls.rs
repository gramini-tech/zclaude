//! `/__cdeck/api/inbox`: what a surface that is signed in at this machine asks of the inbox and
//! writes in it. No other machine may call it: the fleet passes posts on its own lines.

use std::sync::Arc;

use bytes::Bytes;
use futures_util::stream::{self, Stream};
use http::{Method, Request, Response};
use hyper::body::Incoming;
use serde::Serialize;
use serde_json::{Value, json};
use tokio::sync::broadcast::{self, error::RecvError};

use super::Inbox;
use super::writing::Written;
use crate::inbox::chat::Chat;
use crate::inbox::looks::Stretch;
use crate::inbox::post::{Post, PostId, RoomId, What};
use crate::inbox::room::heads::Head;
use crate::inbox::search::Wanted;
use crate::link::Links;
use crate::link::roster;
use crate::model::api::{ApiError, Reply};
use crate::model::js::decode_uri_component;
use crate::model::pool;
use crate::model::time::now_ms;
use crate::router::server::{Body, json_body, said};
use crate::router::sessions::BEAT;
use crate::router::sessions::http::{events, number, text};
use crate::router::sessions::piles::taken_along;
use crate::session::ids::PileId;

/// What a call asks; the rest of its path says it.
enum Asked {
    Rooms,
    Room(RoomId),
    Since,
    Search,
    Events,
    /// A picture or a file of the chat.
    File(PileId),
    /// What a version of a paper has that the one before it had not.
    Changes(PostId),
    /// One to go with what is written next.
    Keep,
    Write(Written),
    /// The person is at a surface.
    Here,
}

pub(super) fn now() -> u64 {
    now_ms().unsigned_abs()
}

impl Asked {
    fn of(method: &Method, rest: &str) -> Option<Self> {
        let parts = rest.split('/').filter(|part| !part.is_empty());
        let parts: Vec<String> = parts.map(decode_uri_component).collect();
        let parts: Vec<&str> = parts.iter().map(String::as_str).collect();
        match *method {
            Method::GET => Self::to_read(&parts),
            Method::POST => Self::to_write(&parts),
            _ => None,
        }
    }

    fn to_write(parts: &[&str]) -> Option<Self> {
        match parts {
            ["files"] => Some(Self::Keep),
            ["here"] => Some(Self::Here),
            _ => Written::of(parts).map(Self::Write),
        }
    }

    fn to_read(parts: &[&str]) -> Option<Self> {
        Some(match parts {
            [] => Self::Rooms,
            ["since"] => Self::Since,
            ["search"] => Self::Search,
            ["events"] => Self::Events,
            ["files", pile] => Self::File(PileId::from(*pile)),
            [_, post, "changes"] => Self::Changes(PostId::from(*post)),
            [room] => Self::Room(RoomId::from(*room)),
            _ => return None,
        })
    }
}

/// A conversation in the list.
#[derive(Serialize)]
struct Row<'a> {
    id: RoomId,
    presence: Option<Value>,
    #[serde(flatten)]
    head: &'a Head,
}

/// What a session does, where a list shows it.
fn presence(up: bool, now: &roster::Now) -> Value {
    let state = if up { now.state.as_str() } else { "asleep" };
    json!({ "state": state, "item": now.item, "status": now.status, "at_ms": now.at_ms })
}

/// The posts of the inbox as they come, each with what is known by then of the one it is about, and
/// with its conversation as a list shows it.
struct Live {
    chat: Arc<Chat>,
    inbox: Inbox,
    new: broadcast::Receiver<Arc<Post>>,
}

/// The post that `post` says something of: for an answer its question, and for news itself.
fn about(post: &Post) -> PostId {
    match &post.what {
        What::Resume { interrupt_id, .. } | What::Withdrawn { interrupt_id, .. } => {
            PostId::of_ask(interrupt_id)
        }
        what => what.about().unwrap_or(&post.id).clone(),
    }
}

/// A post as whoever watches gets it.
fn told(chat: &Chat, post: &Post) -> Bytes {
    let about = about(post);
    let known = chat.room(&post.room, |room| room.about(&about, now()));
    let head = chat.head(&post.room, now()).map(|(head, _)| head);
    let told = json!({
        "room": post.room, "post": post, "of": about, "about": known, "head": head,
    });
    format!("data: {told}\n\n").into()
}

impl Live {
    async fn next(mut self) -> Option<(Bytes, Self)> {
        let told = tokio::select! {
            post = self.new.recv() => match post {
                Ok(post) => told(&self.chat, &post),
                // It has to read what it shows again.
                Err(RecvError::Lagged(_)) => Bytes::from_static(b"event: again\ndata: {}\n\n"),
                Err(RecvError::Closed) => return None,
            },
            // Whoever watches asks again, and sees the new one.
            _ = self.inbox.changed() => return None,
            () = tokio::time::sleep(BEAT) => Bytes::from_static(b": \n\n"),
        };
        Some((told, self))
    }
}

fn live(chat: Arc<Chat>, mut inbox: Inbox) -> impl Stream<Item = Bytes> + Send {
    let chat = inbox.borrow_and_update().clone().unwrap_or(chat);
    let new = chat.new_ones();
    stream::unfold(Live { chat, inbox, new }, Live::next)
}

impl Links {
    /// `rest` is what follows `inbox/`.
    pub(in crate::link) async fn about_the_inbox(
        self: &Arc<Self>,
        rest: &str,
        request: Request<Incoming>,
    ) -> Response<Body> {
        let Some(asked) = Asked::of(request.method(), rest) else {
            return said(Err(ApiError::not_found("no such endpoint")));
        };
        if matches!(asked, Asked::Here) {
            return match json_body(request).await {
                Ok(body) => said(self.is_here(&body)),
                Err(refused) => refused,
            };
        }
        let chat = match self.inbox_or() {
            Ok(chat) => chat,
            Err(error) => return said(Err(error)),
        };
        match asked {
            Asked::File(pile) => self.opens_file(&chat, pile, &request).await,
            Asked::Changes(of) => said(self.changes_of(&chat, &of).await),
            Asked::Keep => said(taken_along(chat.piles(), request).await),
            Asked::Events => events(Ok(live(chat, self.inbox.subscribe()))),
            Asked::Write(written) => match json_body(request).await {
                Ok(body) => said(self.writes_down(chat, written, body).await),
                Err(refused) => refused,
            },
            asked => said(self.looks_up(chat, asked, request.uri().query()).await),
        }
    }

    async fn looks_up(&self, chat: Arc<Chat>, asked: Asked, query: Option<&str>) -> Reply {
        let now = now();
        match asked {
            Asked::Room(room) => {
                let of = Stretch {
                    after_ms: number(query, "after"),
                    before: text(query, "before").map(PostId),
                    most: text(query, "most").and_then(|most| most.parse().ok()),
                };
                pool::blocking(move || seen(&chat, &room, of, now)).await
            }
            Asked::Search => {
                let wanted = Wanted {
                    words: text(query, "q").unwrap_or_default(),
                    by: text(query, "by"),
                    room: text(query, "room").map(RoomId),
                    has: text(query, "has"),
                };
                let found = pool::blocking(move || chat.search(&wanted)).await?;
                Ok(json!({ "posts": found }))
            }
            Asked::Since => {
                let at = number(query, "at");
                let since = pool::blocking(move || chat.since_then(at, now)).await;
                Ok(json!({ "at_ms": now, "rooms": since }))
            }
            _ => {
                let heads = pool::blocking(move || chat.heads(now)).await;
                Ok(self.listed(heads))
            }
        }
    }

    /// The conversations in the order in which they want somebody.
    fn listed(&self, heads: Vec<(RoomId, Head)>) -> Value {
        let machines = roster::of(&self.machines());
        let doing = |session: &str| {
            machines.iter().find_map(|machine| {
                let mut teams = machine.is.teams.iter();
                let team = teams.find(|team| team.opened.id.as_str() == session)?;
                Some((machine.up, &team.now))
            })
        };
        let mut rooms: Vec<_> = heads
            .into_iter()
            .map(|(id, head)| {
                let agent = head.agent.as_ref();
                let doing = agent.and_then(|agent| doing(agent.session.as_str()));
                let is_working = doing.is_some_and(|(up, now)| up && now.state == "working");
                let row = Row {
                    id,
                    presence: doing.map(|(up, now)| presence(up, now)),
                    head: &head,
                };
                (head.rank(is_working), json!(row))
            })
            .collect();
        rooms.sort_by_key(|(rank, _)| *rank);
        let rooms: Vec<Value> = rooms.into_iter().map(|(_, row)| row).collect();
        json!({ "rooms": rooms })
    }
}

/// A conversation: how it stands, its posts as far as they are asked for, and whether there are
/// `more` before them.
fn seen(chat: &Chat, room: &RoomId, of: Stretch, now: u64) -> Reply {
    let (head, upto) = chat
        .head(room, now)
        .ok_or_else(|| ApiError::not_found("There is no such conversation."))?;
    let most = of.most;
    let one_more = Stretch {
        most: most.map(|most| most.saturating_add(1)),
        ..of
    };
    let mut posts = chat.shown(room, &one_more, now)?;
    let over = posts.len().saturating_sub(most.unwrap_or(usize::MAX));
    let posts = posts.split_off(over);
    Ok(json!({ "id": room, "head": head, "upto": upto, "posts": posts, "more": over > 0 }))
}

/// The post `id` and where it stands, for a call that names it.
pub(super) fn one(chat: &Chat, id: &PostId) -> Result<Post, ApiError> {
    let post = chat.one(id)?;
    post.ok_or_else(|| ApiError::not_found("There is no such message."))
}
