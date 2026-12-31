//! A pile as a browser is to take it: as bytes, unless the person opens a file that they were given.

use bytes::Bytes;
use http::{HeaderMap, HeaderValue, Request, Response, StatusCode, header};
use http_body_util::{BodyExt as _, Full, Limited, StreamBody};
use hyper::body::{Frame, Incoming};
use serde_json::json;

use super::http::{off, text};
use crate::model::api::{ApiError, Reply};
use crate::native::tools::look::kind_of;
use crate::router::server::{Body, said};
use crate::session::ids::PileId;
use crate::session::pile::Piles;

/// What a page of an agent's may do: draw and run what is in it. It has an origin of its own, so
/// nothing of the deck is open to it, and it reaches no network.
const LOCKED_IN: &str = "sandbox allow-scripts allow-popups allow-popups-to-escape-sandbox; default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data: blob:; media-src data: blob:; font-src data:; form-action 'none'; base-uri 'none'; frame-ancestors 'self' vscode-webview: vscode-file:";

/// The largest image a session takes: providers refuse 5 MB of base64, and an image that is
/// refused once is refused with every later request.
const IMAGE_MAX: usize = 3_700_000;

/// Keep an image or a PDF that a surface sends for what is said next; the answer names it.
pub async fn taken_in(piles: Piles, request: Request<Incoming>) -> Reply {
    let bytes = Limited::new(request.into_body(), IMAGE_MAX).collect().await;
    let bytes = bytes.map_err(|_| too_large())?.to_bytes();
    off(move || Ok(json!({ "pile": kept(&piles, &bytes)? }))).await
}

fn too_large() -> ApiError {
    ApiError::invalid(format!("It is larger than {} MB.", IMAGE_MAX / 1_000_000))
        .with_hint("Make it smaller, or name its file in the prompt.")
}

/// The same for one that is here whole.
pub(super) fn kept(piles: &Piles, bytes: &[u8]) -> Result<PileId, ApiError> {
    if bytes.len() > IMAGE_MAX {
        return Err(too_large());
    }
    if kind_of(bytes).is_none() {
        return Err(ApiError::invalid(
            "A model takes images (PNG, JPEG, GIF, WebP) and PDFs, and this is neither.",
        ));
    }
    let pile = piles.keep(bytes);
    pile.map_err(|error| ApiError::internal(format!("It was not kept: {error}")))
}

fn no_pile(pile: &PileId) -> ApiError {
    ApiError::not_found(format!("There is no output #{pile} any more."))
        .with_hint("The whole of an output is kept for 7 days.")
}

/// How the query of a call wants a pile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Shows {
    Bytes,
    /// `?page`: a page of its own.
    Page,
    /// `?save=<name>`: a file of that name.
    Saved(String),
}

impl Shows {
    #[must_use]
    pub fn of(query: Option<&str>) -> Self {
        let page = text(query, "page").map(|_| Self::Page);
        page.or_else(|| text(query, "save").map(Self::Saved))
            .unwrap_or(Self::Bytes)
    }

    /// An answer that went well, with the headers for it. It is the machine whose page asks that says
    /// so, never the one that has the file.
    #[must_use]
    pub fn dressed<B>(&self, mut answer: Response<B>) -> Response<B> {
        if answer.status().is_success() {
            self.head(answer.headers_mut());
        }
        answer
    }

    fn head(&self, headers: &mut HeaderMap) {
        let html = HeaderValue::from_static("text/html; charset=utf-8");
        match self {
            Self::Bytes => {}
            Self::Page => {
                headers.insert(header::CONTENT_TYPE, html);
                let locked = HeaderValue::from_static(LOCKED_IN);
                headers.insert(header::CONTENT_SECURITY_POLICY, locked);
            }
            Self::Saved(name) => {
                let name = url::form_urlencoded::byte_serialize(name.as_bytes());
                let name = name.collect::<String>().replace('+', "%20");
                let whole = format!("attachment; filename*=UTF-8''{name}");
                let value = HeaderValue::from_str(&whole);
                headers.extend(value.map(|value| (header::CONTENT_DISPOSITION, value)));
            }
        }
    }
}

/// A pile, or the part of it that is asked for.
pub async fn opened(piles: Piles, pile: PileId, request: &Request<Incoming>) -> Response<Body> {
    let range = request.headers().get(header::RANGE);
    let Some(range) = range.and_then(|range| range.to_str().ok()) else {
        let shows = Shows::of(request.uri().query());
        return shows.dressed(whole(piles, pile).await);
    };
    let range = range.to_owned();
    let read = move || {
        let len = piles.len(&pile).map_err(|_| no_pile(&pile))?;
        let (from, max) = super::range(&range, len);
        let bytes = piles.read(&pile, from, max);
        let bytes = bytes.map_err(|_| no_pile(&pile))?;
        Ok(piece(from, bytes, len))
    };
    off(read).await.unwrap_or_else(|error| said(Err(error)))
}

/// A pile that is read as it is taken: what it grows by meanwhile is asked for by its range.
#[derive(Clone)]
struct Taken {
    piles: Piles,
    pile: PileId,
    len: u64,
}

/// A piece, and where the next one begins.
type Piece = (Frame<Bytes>, u64);

fn framed(at: u64, bytes: Vec<u8>) -> std::io::Result<Piece> {
    let next = at + bytes.len() as u64;
    let piece = (next > at).then(|| (Frame::data(Bytes::from(bytes)), next));
    piece.ok_or_else(|| std::io::Error::other("the output became shorter"))
}

impl Taken {
    /// `None`: that was all.
    fn read(&self, at: u64) -> Result<Option<Vec<u8>>, ApiError> {
        let left = usize::try_from(self.len - at).unwrap_or(usize::MAX);
        let max = left.min(super::PILE_PIECE);
        let read = || {
            let read = self.piles.read(&self.pile, at, max);
            read.map_err(|_| no_pile(&self.pile))
        };
        (at < self.len).then(read).transpose()
    }

    async fn piece(self, at: u64) -> std::io::Result<Option<Piece>> {
        let bytes = off(move || self.read(at)).await;
        let bytes = bytes.map_err(|error| std::io::Error::other(error.message))?;
        bytes.map(|bytes| framed(at, bytes)).transpose()
    }
}

async fn whole(piles: Piles, pile: PileId) -> Response<Body> {
    let known = move || {
        let len = piles.len(&pile).map_err(|_| no_pile(&pile))?;
        Ok(Taken { piles, pile, len })
    };
    let taken = match off(known).await {
        Ok(taken) => taken,
        Err(error) => return said(Err(error)),
    };
    let len = HeaderValue::from(taken.len);
    let pieces = futures_util::stream::try_unfold(0, move |at| taken.clone().piece(at));
    let mut response = Response::new(StreamBody::new(pieces).boxed_unsync());
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_LENGTH, len);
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

/// Which part of a pile it is, as the header says it, and whether it is all of it.
fn place(from: u64, bytes: u64, len: u64) -> (String, StatusCode) {
    let shown = match bytes.checked_sub(1) {
        None => format!("bytes */{len}"),
        Some(last) => format!("bytes {from}-{}/{len}", from + last),
    };
    let is_whole = (from, bytes) == (0, len);
    let status = if is_whole {
        StatusCode::OK
    } else {
        StatusCode::PARTIAL_CONTENT
    };
    (shown, status)
}

fn piece(from: u64, bytes: Vec<u8>, len: u64) -> Response<Body> {
    let (shown, status) = place(from, bytes.len() as u64, len);
    let bytes = Full::new(Bytes::from(bytes)).map_err(|never| match never {});
    let mut response = Response::new(bytes.boxed_unsync());
    *response.status_mut() = status;
    let headers = response.headers_mut();
    as_bytes(headers);
    let shown = HeaderValue::from_str(&shown);
    headers.extend(shown.map(|shown| (header::CONTENT_RANGE, shown)));
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_is_locked_in_a_saved_file_keeps_its_name_and_everything_else_is_bytes() {
        let headers = |query: Option<&str>, status: u16| {
            let answer = Response::builder().status(status).body(()).unwrap();
            let answer = Shows::of(query).dressed(answer);
            answer.into_parts().0.headers
        };
        let page = headers(Some("page"), 200);
        let policy = page["content-security-policy"].to_str().unwrap();
        assert_eq!(page["content-type"], "text/html; charset=utf-8");
        assert!(policy.starts_with("sandbox ") && !policy.contains("allow-same-origin"));
        assert!(policy.contains("default-src 'none'") && !policy.contains("http"));
        let saved = headers(Some("save=a%20b%22%0d%0a.txt"), 200);
        assert_eq!(
            saved["content-disposition"],
            "attachment; filename*=UTF-8''a%20b%22%0D%0A.txt"
        );
        assert!(headers(None, 200).is_empty() && headers(Some("page"), 404).is_empty());
    }
}
