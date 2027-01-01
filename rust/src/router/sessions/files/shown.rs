//! A file of a session's folder on its way to whoever looks at it.

use std::fs::{File, Metadata};
use std::io::{self, Read as _, Seek as _, SeekFrom};
use std::path::Path;
use std::sync::Mutex;
use std::time::UNIX_EPOCH;

use http::{HeaderValue, Response, StatusCode, header};
use http_body_util::{BodyExt as _, Empty};

use super::super::locked;
use super::super::streamed::Streamed;
use crate::model::api::ApiError;
use crate::native::tools::look::kind_of;
use crate::router::server::Body;

/// By its first bytes a file is taken for a text or for something else.
const HEAD: u64 = 8 << 10;
const TEXT: &str = "text/plain; charset=utf-8";
const BYTES: &str = "application/octet-stream";

/// A file as it is sent.
pub(in crate::router::sessions) struct Shown {
    pub bytes: Streamed,
    pub kind: &'static str,
    /// Another one once the file is another.
    pub tag: Option<String>,
}

fn kind(head: &[u8]) -> &'static str {
    let known = kind_of(head).map(|(_, kind)| kind);
    // The last letter may be cut in two.
    let is_text = |error: std::str::Utf8Error| error.error_len().is_none();
    let is_text = !head.contains(&0) && std::str::from_utf8(head).map_or_else(is_text, |_| true);
    known.unwrap_or(if is_text { TEXT } else { BYTES })
}

fn piece(file: &Mutex<File>, at: u64, max: u64) -> io::Result<Vec<u8>> {
    let mut file = locked(file);
    file.seek(SeekFrom::Start(at))?;
    let mut bytes = Vec::new();
    file.by_ref().take(max).read_to_end(&mut bytes)?;
    drop(file);
    Ok(bytes)
}

fn nothing_new() -> Response<Body> {
    let nothing = Empty::new().map_err(|never| match never {});
    let mut answer = Response::new(nothing.boxed_unsync());
    *answer.status_mut() = StatusCode::NOT_MODIFIED;
    answer
}

impl Shown {
    pub(super) fn open(path: &Path, known: &Metadata) -> io::Result<Self> {
        let file = Mutex::new(File::open(path)?);
        let kind = kind(&piece(&file, 0, HEAD)?);
        let changed = known.modified().ok();
        let changed = changed.and_then(|at| at.duration_since(UNIX_EPOCH).ok());
        let version = changed.map(|at| format!("\"{:x}-{:x}\"", known.len(), at.as_nanos()));
        let bytes = Streamed::new(known.len(), move |at, max| {
            let read = piece(&file, at, max as u64);
            read.map_err(|error| ApiError::internal(error.to_string()))
        });
        Ok(Self {
            bytes,
            kind,
            tag: version,
        })
    }

    pub(super) fn held(held: Vec<u8>) -> Self {
        let first = usize::try_from(HEAD).unwrap_or(usize::MAX);
        let kind = kind(held.get(..first).unwrap_or(&held));
        let bytes = Streamed::new(held.len() as u64, move |at, max| {
            let at = usize::try_from(at).unwrap_or(usize::MAX);
            Ok(held.iter().skip(at).take(max).copied().collect())
        });
        Self {
            bytes,
            kind,
            tag: None,
        }
    }

    /// The answer to a request for it, by one that holds the one with the tag `held`.
    pub(in crate::router::sessions) fn answer(self, held: Option<&str>) -> Response<Body> {
        let is_held = held.is_some() && self.tag.as_deref() == held;
        let (bytes, kind) = (self.bytes, self.kind);
        let mut answer = (is_held.then(nothing_new)).unwrap_or_else(|| bytes.answer(kind));
        let tag = self.tag.and_then(|tag| HeaderValue::try_from(tag).ok());
        let named = tag.map(|tag| (header::ETAG, tag));
        answer.headers_mut().extend(named);
        answer
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_is_what_its_first_bytes_say() {
        for (head, is) in [
            (&b"fn main() {}"[..], TEXT),
            ("ä".as_bytes().get(..1).unwrap(), TEXT),
            (b"\x89PNG\r\n\x1a\n", "image/png"),
            (b"a\0b", BYTES),
            (b"\xff\xfea", BYTES),
            (b"", TEXT),
        ] {
            assert_eq!(kind(head), is, "{head:?}");
        }
    }
}
