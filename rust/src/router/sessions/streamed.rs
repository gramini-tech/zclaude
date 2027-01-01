//! Bytes that are read from the disk as they are taken, so that a large file is never held whole.

use std::io;
use std::sync::Arc;

use bytes::Bytes;
use http::{HeaderMap, HeaderValue, Response, header};
use http_body_util::{BodyExt as _, StreamBody};
use hyper::body::Frame;

use super::PILE_PIECE;
use super::http::off;
use crate::model::api::ApiError;
use crate::router::server::Body;

/// Reads as many bytes as the second number says, from the first on.
type Read = dyn Fn(u64, usize) -> Result<Vec<u8>, ApiError> + Send + Sync;

/// What is sent, `len` bytes of it: what it grows by meanwhile is asked for anew.
#[derive(Clone)]
pub(super) struct Streamed {
    len: u64,
    read: Arc<Read>,
}

/// A piece, and where the next one begins.
type Piece = (Frame<Bytes>, u64);

fn framed(at: u64, bytes: Vec<u8>) -> io::Result<Piece> {
    let next = at + bytes.len() as u64;
    let piece = (next > at).then(|| (Frame::data(Bytes::from(bytes)), next));
    piece.ok_or_else(|| io::Error::other("it became shorter"))
}

/// A browser takes it for `kind` and for nothing else, and does not keep it.
pub(super) fn only_as(headers: &mut HeaderMap, kind: &'static str) {
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(kind));
    let only = HeaderValue::from_static("nosniff");
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, only);
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
}

impl Streamed {
    pub(super) fn new(
        len: u64,
        read: impl Fn(u64, usize) -> Result<Vec<u8>, ApiError> + Send + Sync + 'static,
    ) -> Self {
        let read = Arc::new(read);
        Self { len, read }
    }

    /// `None`: that was all.
    fn next(&self, at: u64) -> Result<Option<Vec<u8>>, ApiError> {
        let left = usize::try_from(self.len.saturating_sub(at)).unwrap_or(usize::MAX);
        let max = left.min(PILE_PIECE);
        (max > 0).then(|| (self.read)(at, max)).transpose()
    }

    async fn piece(self, at: u64) -> io::Result<Option<Piece>> {
        let bytes = off(move || self.next(at)).await;
        let bytes = bytes.map_err(|error| io::Error::other(error.message))?;
        bytes.map(|bytes| framed(at, bytes)).transpose()
    }

    /// The answer, as `kind`.
    pub(super) fn answer(self, kind: &'static str) -> Response<Body> {
        let len = HeaderValue::from(self.len);
        let pieces = futures_util::stream::try_unfold(0, move |at| self.clone().piece(at));
        let mut response = Response::new(StreamBody::new(pieces).boxed_unsync());
        let headers = response.headers_mut();
        headers.insert(header::CONTENT_LENGTH, len);
        only_as(headers, kind);
        response
    }
}
