//! A document as Firestore writes it, and what a file is cut into: a document holds a megabyte at most.

use std::ops::Range;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use sha2::{Digest as _, Sha256};

use crate::fleet::google::Fault;
use crate::model::paths::hex;

/// The longest piece.
const PIECE: usize = 900_000;
/// So many pieces go in one request, which takes ten megabytes of text.
const AT_ONCE: usize = 6;

/// What a document says, by field.
#[derive(Debug, Default, Deserialize)]
pub(super) struct Fields(Map<String, Value>);

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Document {
    /// Its whole path.
    pub name: String,
    #[serde(default)]
    pub fields: Fields,
    create_time: String,
}

impl Document {
    /// The last part of its path.
    pub fn id(&self) -> &str {
        self.name.rsplit('/').next().unwrap_or_default()
    }

    /// Since it was made, at `now`.
    pub fn age_ms(&self, now: i64) -> Result<i64, Fault> {
        let at = chrono::DateTime::parse_from_rfc3339(&self.create_time);
        let at = at.map_err(|why| Fault::Odd(format!("a time that is none: {why}")))?;
        Ok(now - at.timestamp_millis())
    }

    /// What files are sorted by, the oldest first.
    pub fn age_mark(&self) -> (&str, &str) {
        (&self.create_time, &self.name)
    }
}

impl Fields {
    pub fn text(&self, field: &str) -> Option<&str> {
        self.0.get(field)?.get("stringValue")?.as_str()
    }

    pub fn count(&self, field: &str) -> Option<u64> {
        let count = self.0.get(field)?.get("integerValue")?.as_str()?;
        count.parse().ok()
    }

    pub fn bytes(&self) -> Option<Vec<u8>> {
        let bytes = self.0.get("bytes")?.get("bytesValue")?.as_str()?;
        STANDARD.decode(bytes).ok()
    }
}

pub(super) fn text(value: &str) -> Value {
    json!({ "stringValue": value })
}

pub(super) fn count(value: u64) -> Value {
    json!({ "integerValue": value.to_string() })
}

fn bytes(value: &[u8]) -> Value {
    json!({ "bytesValue": STANDARD.encode(value) })
}

/// A file, cut for the store. Pieces are named after what is in all of them together, so those of one
/// writing never mix with those of another.
pub(super) struct Cut<'a> {
    all: &'a [u8],
    pub sha: String,
}

impl<'a> Cut<'a> {
    pub fn of(all: &'a [u8]) -> Self {
        let sha = hex(&Sha256::digest(all));
        Self { all, sha }
    }

    /// How many pieces lie beside the document itself; none where all of it fits in there.
    pub fn pieces(&self) -> usize {
        if self.all.len() <= PIECE {
            0
        } else {
            self.all.len().div_ceil(PIECE)
        }
    }

    /// What the document says of it.
    pub fn head(&self) -> Map<String, Value> {
        let mut fields = Map::new();
        let pieces = self.pieces();
        fields.insert("parts".to_owned(), count(pieces as u64));
        fields.insert("size".to_owned(), count(self.all.len() as u64));
        fields.insert("sha".to_owned(), text(&self.sha));
        if pieces == 0 {
            fields.insert("bytes".to_owned(), bytes(self.all));
        }
        fields
    }

    /// The names of the pieces, and what goes into them, as many together as one request takes.
    pub fn requests(&self) -> impl Iterator<Item = Vec<(String, Value)>> {
        let all = 0..self.pieces();
        let starts = all.clone().step_by(AT_ONCE);
        starts.map(move |from| {
            let some: Range<usize> = from..all.end.min(from + AT_ONCE);
            some.filter_map(|n| {
                let piece = self.all.chunks(PIECE).nth(n)?;
                Some((piece_of(&self.sha, n), json!({ "bytes": bytes(piece) })))
            })
            .collect()
        })
    }
}

/// What piece `n` of a file is called.
pub(super) fn piece_of(sha: &str, n: usize) -> String {
    let start: String = sha.chars().take(16).collect();
    format!("{start}-{n}")
}

/// Whether `all` is what the file was when it was written.
pub(super) fn whole(all: Vec<u8>, sha: &str) -> Result<Vec<u8>, Fault> {
    let is_so = hex(&Sha256::digest(&all)) == sha;
    let why = || Fault::Odd("a file is not what was written".to_owned());
    is_so.then_some(all).ok_or_else(why)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_is_cut_so_that_every_document_and_every_request_takes_it() {
        let sizes = |size: usize| -> Vec<usize> {
            let all = vec![7; size];
            Cut::of(&all).requests().map(|some| some.len()).collect()
        };
        assert_eq!(sizes(PIECE), Vec::<usize>::new());
        assert_eq!(sizes(PIECE + 1), [2]);
        assert_eq!(sizes(PIECE * 7), [6, 1]);
        let small = Cut::of(b"small");
        assert!(small.head().contains_key("bytes"));
        assert!(whole(b"small".to_vec(), &small.sha).is_ok());
        assert!(matches!(
            whole(b"Small".to_vec(), &small.sha),
            Err(Fault::Odd(_))
        ));
    }
}
