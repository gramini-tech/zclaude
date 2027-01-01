//! What is said on a line: calls, each a stream of its own, in pieces that take turns. Both ends have
//! the same list: `ui/packages/line/src/frames.ts`.
//!
//! ```text
//! stream (4 bytes) | kind (1 byte) | the rest
//! ```

use bytes::{BufMut as _, Bytes, BytesMut};
use serde::{Deserialize, Serialize};

/// The largest piece of a body. A line says nothing else while one is on its way.
pub const PIECE: usize = 32 << 10;
/// So much of one body may be on its way before the other end has used some of it.
pub const WINDOW: usize = 256 << 10;
const HEAD: usize = 5;

const ASK: u8 = 0;
const BODY: u8 = 1;
const END: u8 = 2;
const ANSWER: u8 = 3;
const CANCEL: u8 = 4;
const MORE: u8 = 5;

/// Names and values, as HTTP has them before a body and after it.
pub type Heads = Vec<(String, String)>;

/// A call, as it begins.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ask {
    pub method: String,
    pub path: String,
    #[serde(default)]
    pub heads: Heads,
    /// Whether a body follows.
    #[serde(default)]
    pub body: bool,
}

/// What comes of it, before its body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Answer {
    pub status: u16,
    pub heads: Heads,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum What {
    Ask(Ask),
    Body(Bytes),
    /// The body is over; with what HTTP says after one.
    End(Heads),
    Answer(Answer),
    /// Whoever says it wants no more of it, or has none.
    Cancel,
    /// So many bytes of the body were used, and as many more may come.
    More(u32),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub stream: u32,
    pub what: What,
}

fn text(of: &impl Serialize) -> Bytes {
    serde_json::to_vec(of).unwrap_or_default().into()
}

impl What {
    fn said(self) -> (u8, Bytes) {
        match self {
            Self::Ask(ask) => (ASK, text(&ask)),
            Self::Body(piece) => (BODY, piece),
            Self::End(heads) if heads.is_empty() => (END, Bytes::new()),
            Self::End(heads) => (END, text(&heads)),
            Self::Answer(answer) => (ANSWER, text(&answer)),
            Self::Cancel => (CANCEL, Bytes::new()),
            Self::More(count) => (MORE, Bytes::copy_from_slice(&count.to_be_bytes())),
        }
    }

    fn heard(kind: u8, rest: Bytes) -> Option<Self> {
        match kind {
            ASK => serde_json::from_slice(&rest).ok().map(Self::Ask),
            BODY => Some(Self::Body(rest)),
            END if rest.is_empty() => Some(Self::End(Heads::new())),
            END => serde_json::from_slice(&rest).ok().map(Self::End),
            ANSWER => serde_json::from_slice(&rest).ok().map(Self::Answer),
            CANCEL => Some(Self::Cancel),
            MORE => Some(Self::More(u32::from_be_bytes(
                rest.as_ref().try_into().ok()?,
            ))),
            _ => None,
        }
    }
}

impl Frame {
    #[must_use]
    pub fn to_bytes(self) -> Bytes {
        let (kind, rest) = self.what.said();
        let mut out = BytesMut::with_capacity(HEAD + rest.len());
        out.put_u32(self.stream);
        out.put_u8(kind);
        out.put(rest);
        out.freeze()
    }

    /// `None`: nobody who speaks as this end does said that.
    #[must_use]
    pub fn of(mut bytes: Bytes) -> Option<Self> {
        let (head, _) = bytes.split_first_chunk::<HEAD>()?;
        let [a, b, c, d, kind] = *head;
        let what = What::heard(kind, bytes.split_off(HEAD))?;
        let stream = u32::from_be_bytes([a, b, c, d]);
        Some(Self { stream, what })
    }
}
