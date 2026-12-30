//! The calls about sessions, under `/__cdeck/api/`. A surface uses all but the last four, which
//! are a worker's: it has a ticket for its own session and for nothing else here.

use std::sync::Arc;

use bytes::Bytes;
use futures_util::stream::{Stream, StreamExt as _};
use http::{HeaderMap, HeaderValue, Request, Response, header};
use http_body_util::{BodyExt as _, Limited, StreamBody};
use hyper::body::{Frame, Incoming};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

pub use super::asked::Asked;
use super::looks::looked_up;
use super::piles::opened;
use super::{Given, Open, Sessions, answer_of};
use crate::model::api::{ApiError, Reply};
use crate::router::server::{Body, json_body, said};
use crate::session::event::Author;
use crate::session::ids::SessionId;

/// The largest image a session takes: providers refuse 5 MB of base64, and an image that is
/// refused once is refused with every later request.
const IMAGE_MAX: usize = 3_700_000;

fn named<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name).and_then(|value| value.to_str().ok())
}

/// The ticket a request carries, as a bearer or in the header that model calls use.
#[must_use]
pub fn ticket_of(headers: &HeaderMap) -> Option<&str> {
    let text = |name: &str| named(headers, name);
    text("x-cdeck-token")
        .or_else(|| text("authorization").and_then(|v| v.strip_prefix("Bearer ")))
        .map(str::trim)
        .filter(|t| t.starts_with("cdw_"))
}

pub(super) fn read<T: DeserializeOwned>(body: Value) -> Result<T, ApiError> {
    serde_json::from_value(body).map_err(|error| ApiError::invalid(error.to_string()))
}

pub(super) fn text(query: Option<&str>, name: &str) -> Option<String> {
    url::form_urlencoded::parse(query.unwrap_or_default().as_bytes())
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.into_owned())
}

/// A number from the query, 0 where it is missing.
fn number(query: Option<&str>, name: &str) -> u64 {
    text(query, name)
        .and_then(|value| value.parse().ok())
        .unwrap_or(0)
}

/// Answer an admitted call.
pub async fn answer(
    sessions: &Arc<Sessions>,
    asked: Asked,
    request: Request<Incoming>,
) -> Response<Body> {
    if asked.only_looks() {
        let query = request.uri().query().map(str::to_owned);
        let sessions = Arc::clone(sessions);
        return said(off(move || looked_up(&sessions, asked, query.as_deref())).await);
    }
    match asked {
        Asked::Remove(id) => said(sessions.remove(&id).await),
        Asked::Image(id) => said(image(sessions, id, request).await),
        Asked::Events(id) => {
            // A browser that reconnects by itself says how far it was.
            let last = named(request.headers(), "last-event-id").and_then(|v| v.parse().ok());
            let after = last.unwrap_or_else(|| number(request.uri().query(), "after"));
            events(sessions.follow(&id, after))
        }
        Asked::Ui(id) => {
            let after = number(request.uri().query(), "after");
            events(sessions.view(&id, after).await)
        }
        Asked::Pile(id, pile) => opened(sessions, (id, pile), &request).await,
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
            ApiError::invalid(format!("It is larger than {} MB.", IMAGE_MAX / 1_000_000))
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
        Asked::Login(_) => sessions.signs_in(body).await,
        Asked::Code(id) => sessions.knows_of_code(id, body).await,
        Asked::Child(id) => sessions.open_child(&id, read(body)?).await,
        Asked::Tell(id, child) => sessions.order_child(&id, &child, read(body)?).await,
        _ => Err(ApiError::invalid("that call takes no body")),
    }
}

/// Work that reads files, off the threads that serve.
pub(crate) async fn off<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, ApiError> + Send + 'static,
) -> Result<T, ApiError> {
    crate::model::pool::begin(work)
        .await
        .unwrap_or_else(|_| Err(ApiError::internal("the call failed inside the daemon")))
}

fn events<S>(stream: Result<S, ApiError>) -> Response<Body>
where
    S: Stream<Item = Bytes> + Send + 'static,
{
    let stream = match stream {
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
