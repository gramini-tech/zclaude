//! The calls about sessions, under `/__cdeck/api/`. Some are a worker's alone ([`Asked::worker_of`]),
//! which has a ticket for its own session; its orders come on a stream (`super::work`).

use std::sync::Arc;

use bytes::Bytes;
use futures_util::stream::{Stream, StreamExt as _};
use http::{HeaderMap, HeaderValue, Request, Response, header};
use http_body_util::{BodyExt as _, StreamBody};
use hyper::body::{Frame, Incoming};
use serde::de::DeserializeOwned;
use serde_json::Value;

pub use super::asked::Asked;
use super::looks::looked_up;
use super::piles::{opened, taken_in};
use super::{Given, Open, Sessions, answer_of};
use crate::model::api::ApiError;
use crate::router::server::{Body, json_body, json_within, said};
use crate::session::event::Author;
use crate::session::ids::SessionId;

/// The most that a program sends that leads a session: the whole conversation, with its pictures.
const LED_MAX: usize = 32 << 20;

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

pub(crate) fn text(query: Option<&str>, name: &str) -> Option<String> {
    url::form_urlencoded::parse(query.unwrap_or_default().as_bytes())
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.into_owned())
}

/// A number from the query, 0 where it is missing.
pub(crate) fn number(query: Option<&str>, name: &str) -> u64 {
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
        Asked::Image(id) => match sessions.piles(&id) {
            Ok(piles) => said(taken_in(piles, request).await),
            Err(error) => said(Err(error)),
        },
        Asked::Events(id) => events(sessions.follow(&id, reached(&request))),
        Asked::Ui(id) => shown(sessions, &id, &request).await,
        Asked::Run(id) => led(sessions, &id, request).await,
        Asked::File(id) => file(sessions, id, &request).await,
        Asked::Pile(id, pile) => match sessions.piles(&id) {
            Ok(piles) => opened(piles, pile, &request).await,
            Err(error) => said(Err(error)),
        },
        _ => match json_body(request).await {
            Ok(body) => said(write(sessions, asked, body).await),
            Err(refused) => refused,
        },
    }
}

/// The session in AG-UI, from where its front end is, or its last events alone.
async fn shown(
    sessions: &Arc<Sessions>,
    id: &SessionId,
    request: &Request<Incoming>,
) -> Response<Body> {
    let query = request.uri().query();
    let most = text(query, "most").and_then(|most| most.parse().ok());
    events(sessions.view(id, number(query, "after"), most).await)
}

/// A file of the session's folder. Whoever holds it as it is gets no second copy.
async fn file(
    sessions: &Arc<Sessions>,
    id: SessionId,
    request: &Request<Incoming>,
) -> Response<Body> {
    let query = request.uri().query();
    let at = text(query, "at").unwrap_or_default();
    let of_head = text(query, "then").is_some_and(|then| then == "head");
    let held = named(request.headers(), "if-none-match").map(ToOwned::to_owned);
    let sessions = Arc::clone(sessions);
    let shown = off(move || sessions.file(&id, &at, of_head)).await;
    shown.map_or_else(
        |error| said(Err(error)),
        |shown| shown.answer(held.as_deref()),
    )
}

/// How far a front end is: a browser that reconnects by itself says so in a header.
fn reached(request: &Request<Incoming>) -> u64 {
    let last = named(request.headers(), "last-event-id").and_then(|v| v.parse().ok());
    last.unwrap_or_else(|| number(request.uri().query(), "after"))
}

/// One run of a program that leads the session.
async fn led(
    sessions: &Arc<Sessions>,
    id: &SessionId,
    request: Request<Incoming>,
) -> Response<Body> {
    match json_within(request, LED_MAX).await {
        Ok(body) => match read(body) {
            Ok(input) => events(sessions.led(id, input).await),
            Err(error) => said(Err(error)),
        },
        Err(refused) => refused,
    }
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
        Asked::Login(_) => sessions.signs_in(body).await,
        Asked::Code(id) => sessions.knows_of_code(id, body).await,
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

/// `stream` as server-sent events.
pub(crate) fn events<S>(stream: Result<S, ApiError>) -> Response<Body>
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
