//! The calls about sessions, under `/__cdeck/api/`. A surface uses all but the last four, which
//! are a worker's: it has a ticket for its own session and for nothing else here.

use std::sync::Arc;

use bytes::Bytes;
use futures_util::StreamExt as _;
use http::{HeaderMap, HeaderValue, Method, Request, Response, StatusCode, header};
use http_body_util::{BodyExt as _, Full, Limited, StreamBody};
use hyper::body::{Frame, Incoming};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use super::{Given, Open, Sessions, answer_of};
use crate::harness::{self, Place};
use crate::model::api::{ApiError, Reply};
use crate::model::env::Env;
use crate::router::server::{Body, json_body, said};
use crate::session::event::Author;
use crate::session::ids::{PileId, SessionId};

/// The largest image a session takes: providers refuse 5 MB of base64, and an image that is
/// refused once is refused with every later request.
const IMAGE_MAX: usize = 3_700_000;

/// Which call it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Asked {
    Harnesses,
    /// The folders that teams worked in, and where each comes from.
    Projects,
    Open,
    Show(SessionId),
    Order(SessionId),
    Move(SessionId),
    Remove(SessionId),
    Events(SessionId),
    Pile(SessionId, PileId),
    /// An image for the session, to be named in what is said next.
    Image(SessionId),
    /// What can be called up in it by name.
    Commands(SessionId),
    Work(SessionId),
    Feed(SessionId),
    /// A session starts a child.
    Child(SessionId),
    /// A session says something to a child of its own.
    Tell(SessionId, SessionId),
}

impl Asked {
    /// `None`: not a call about sessions.
    #[must_use]
    pub fn of(method: &Method, path: &str) -> Option<Self> {
        let path = path.strip_prefix("/__cdeck/api/")?;
        let parts: Vec<&str> = path.split('/').collect();
        Some(match (method.as_str(), parts.as_slice()) {
            ("GET", ["harnesses"]) => Self::Harnesses,
            ("GET", ["projects"]) => Self::Projects,
            ("POST", ["sessions"]) => Self::Open,
            ("GET", ["sessions", id]) => Self::Show((*id).into()),
            ("POST", ["sessions", id, "orders"]) => Self::Order((*id).into()),
            ("POST", ["sessions", id, "move"]) => Self::Move((*id).into()),
            ("DELETE", ["sessions", id]) => Self::Remove((*id).into()),
            ("GET", ["sessions", id, "events"]) => Self::Events((*id).into()),
            ("GET", ["sessions", id, "piles", pile]) => Self::Pile((*id).into(), (*pile).into()),
            ("POST", ["sessions", id, "piles"]) => Self::Image((*id).into()),
            ("GET", ["sessions", id, "commands"]) => Self::Commands((*id).into()),
            ("POST", ["sessions", id, "work"]) => Self::Work((*id).into()),
            ("POST", ["sessions", id, "feed"]) => Self::Feed((*id).into()),
            ("POST", ["sessions", id, "children"]) => Self::Child((*id).into()),
            ("POST", ["sessions", id, "children", child]) => {
                Self::Tell((*id).into(), (*child).into())
            }
            _ => return None,
        })
    }

    /// The session whose worker alone may call this.
    #[must_use]
    pub const fn worker_of(&self) -> Option<&SessionId> {
        match self {
            Self::Work(id) | Self::Feed(id) | Self::Child(id) | Self::Tell(id, _) => Some(id),
            _ => None,
        }
    }
}

/// The ticket a request carries, as a bearer or in the header that model calls use.
#[must_use]
pub fn ticket_of(headers: &HeaderMap) -> Option<&str> {
    let text = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());
    text("x-cdeck-token")
        .or_else(|| text("authorization").and_then(|v| v.strip_prefix("Bearer ")))
        .map(str::trim)
        .filter(|t| t.starts_with("cdw_"))
}

fn read<T: DeserializeOwned>(body: Value) -> Result<T, ApiError> {
    serde_json::from_value(body).map_err(|error| ApiError::invalid(error.to_string()))
}

/// A number from the query, 0 where it is missing.
fn number(query: Option<&str>, name: &str) -> u64 {
    url::form_urlencoded::parse(query.unwrap_or_default().as_bytes())
        .find(|(key, _)| key == name)
        .and_then(|(_, value)| value.parse().ok())
        .unwrap_or(0)
}

/// Answer an admitted call.
pub async fn answer(
    sessions: &Arc<Sessions>,
    asked: Asked,
    request: Request<Incoming>,
) -> Response<Body> {
    match asked {
        Asked::Harnesses => said(Ok(harnesses())),
        Asked::Projects => {
            let sessions = Arc::clone(sessions);
            said(off(move || sessions.projects()).await)
        }
        Asked::Show(id) => {
            let sessions = Arc::clone(sessions);
            said(off(move || sessions.show(&id)).await)
        }
        Asked::Remove(id) => said(sessions.remove(&id).await),
        Asked::Commands(id) => {
            let sessions = Arc::clone(sessions);
            said(off(move || sessions.commands(&id)).await)
        }
        Asked::Image(id) => said(image(sessions, id, request).await),
        Asked::Events(id) => {
            // A browser that reconnects by itself says how far it was.
            let last = request
                .headers()
                .get("last-event-id")
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.parse().ok());
            let after = last.unwrap_or_else(|| number(request.uri().query(), "after"));
            events(sessions, &id, after)
        }
        Asked::Pile(id, pile) => {
            let range = request
                .headers()
                .get(header::RANGE)
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned);
            let sessions = Arc::clone(sessions);
            let Some(range) = range else {
                return whole(sessions, id, pile).await;
            };
            piece(
                off(move || {
                    let len = sessions.pile_len(&id, &pile)?;
                    let (from, max) = super::range(&range, len);
                    let bytes = sessions.pile(&id, &pile, from, max)?;
                    Ok((from, bytes, len))
                })
                .await,
            )
        }
        _ => match json_body(request).await {
            Ok(body) => said(write(sessions, asked, body).await),
            Err(refused) => refused,
        },
    }
}

/// Take an image into the session's piles; the answer names it.
async fn image(sessions: &Arc<Sessions>, id: SessionId, request: Request<Incoming>) -> Reply {
    let bytes = Limited::new(request.into_body(), IMAGE_MAX)
        .collect()
        .await
        .map_err(|_| {
            ApiError::invalid(format!(
                "The image is larger than {} MB.",
                IMAGE_MAX / 1_000_000
            ))
            .with_hint("Make it smaller, or name its file in the prompt.")
        })?
        .to_bytes();
    let sessions = Arc::clone(sessions);
    off(move || sessions.keep_image(&id, &bytes)).await
}

async fn write(sessions: &Arc<Sessions>, asked: Asked, body: Value) -> Result<Value, ApiError> {
    match asked {
        Asked::Open => {
            let open: Open = read(body)?;
            let sessions = Arc::clone(sessions);
            off(move || sessions.open(open)).await
        }
        Asked::Order(id) => {
            let given: Given = read(body)?;
            let by = Author::Owner {
                at: given.at.clone(),
            };
            answer_of(sessions.order(&id, by, given).await?)
        }
        Asked::Move(id) => sessions.go_elsewhere(&id, read(body)?).await,
        Asked::Work(id) => {
            let orders = sessions.work(&id, read(body)?).await;
            Ok(serde_json::to_value(orders).unwrap_or_default())
        }
        Asked::Feed(id) => {
            sessions.feed(&id, read(body)?);
            Ok(json!({}))
        }
        Asked::Child(id) => sessions.open_child(&id, read(body)?).await,
        Asked::Tell(id, child) => sessions.order_child(&id, &child, read(body)?).await,
        _ => Err(ApiError::invalid("that call takes no body")),
    }
}

/// Work that reads files, off the threads that serve.
pub(crate) async fn off<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, ApiError> + Send + 'static,
) -> Result<T, ApiError> {
    tokio::task::spawn_blocking(work)
        .await
        .unwrap_or_else(|_| Err(ApiError::internal("the call failed inside the daemon")))
}

fn harnesses() -> Value {
    let env = Env::process();
    let all: Vec<Value> = harness::all()
        .iter()
        .map(|h| {
            let ready = match h.ready(Place::Headless, &env) {
                Ok(ready) => json!({ "ready": ready }),
                Err(fault) => json!({ "fault": fault }),
            };
            json!({
                "id": h.id(),
                "state": ready,
                "can": h.can(Place::Headless),
                "options": h.options(Place::Headless),
            })
        })
        .collect();
    json!({ "harnesses": all })
}

fn events(sessions: &Sessions, id: &SessionId, after: u64) -> Response<Body> {
    let stream = match sessions.follow(id, after) {
        Ok(stream) => stream,
        Err(error) => return said(Err(error)),
    };
    let frames = stream.map(|piece| Ok::<_, std::io::Error>(Frame::data(piece)));
    let mut response = Response::new(StreamBody::new(frames).boxed_unsync());
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

/// All of a pile, read as it is taken: what it grows by meanwhile is asked for by its range.
async fn whole(sessions: Arc<Sessions>, id: SessionId, pile: PileId) -> Response<Body> {
    let (of, name) = (Arc::clone(&sessions), (id.clone(), pile.clone()));
    let len = match off(move || of.pile_len(&name.0, &name.1)).await {
        Ok(len) => len,
        Err(error) => return said(Err(error)),
    };
    let pieces = futures_util::stream::try_unfold(0_u64, move |at| {
        let (sessions, id, pile) = (Arc::clone(&sessions), id.clone(), pile.clone());
        async move {
            let left = usize::try_from(len - at).unwrap_or(usize::MAX);
            if left == 0 {
                return Ok(None);
            }
            let max = left.min(super::PILE_PIECE);
            let bytes = off(move || sessions.pile(&id, &pile, at, max))
                .await
                .map_err(|error| std::io::Error::other(error.message))?;
            if bytes.is_empty() {
                return Err(std::io::Error::other("the output became shorter"));
            }
            let next = at + bytes.len() as u64;
            Ok(Some((Frame::data(Bytes::from(bytes)), next)))
        }
    });
    let mut response = Response::new(StreamBody::new(pieces).boxed_unsync());
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_LENGTH, HeaderValue::from(len));
    as_bytes(headers);
    response
}

/// Whatever a command printed is shown as text and never run as a page.
fn as_bytes(headers: &mut HeaderMap) {
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/octet-stream"),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
}

fn piece(read: Result<(u64, Vec<u8>, u64), ApiError>) -> Response<Body> {
    let (from, bytes, len) = match read {
        Ok(read) => read,
        Err(error) => return said(Err(error)),
    };
    let whole = from == 0 && bytes.len() as u64 == len;
    let shown = if bytes.is_empty() {
        format!("bytes */{len}")
    } else {
        format!("bytes {from}-{}/{len}", from + bytes.len() as u64 - 1)
    };
    let mut response = Response::new(
        Full::new(Bytes::from(bytes))
            .map_err(|never| match never {})
            .boxed_unsync(),
    );
    if !whole {
        *response.status_mut() = StatusCode::PARTIAL_CONTENT;
    }
    let headers = response.headers_mut();
    as_bytes(headers);
    if let Ok(value) = HeaderValue::from_str(&shown) {
        headers.insert(header::CONTENT_RANGE, value);
    }
    response
}
