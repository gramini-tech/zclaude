//! The browser's end of a line, for tests: what the page does, said step by step.

#![allow(clippy::must_use_candidate, clippy::missing_panics_doc)]

use std::collections::{BTreeMap, VecDeque};
use std::time::Duration;

use bytes::Bytes;
use serde_json::Value;
use tokio::sync::mpsc;

use super::cpace::{Given, Proof, Share};
use super::frames::{Ask, Frame, Heads, What};
use super::noise::tests::Begun;
use super::noise::{Line, Pair};

pub struct Browser {
    pub line: Line,
    pub says: mpsc::Sender<Bytes>,
    pub hears: mpsc::Receiver<Bytes>,
    last: u32,
    /// What came for a call while another one was waited for.
    aside: VecDeque<Frame>,
}

/// The first message of the line that the browser `own` begins with `other`, and what answers it.
pub fn begins(
    other: &[u8; 32],
    own: Pair,
    before: &[u8],
) -> (Vec<u8>, impl FnOnce(&[u8]) -> Option<Line>) {
    let (hello, begun) = Begun::to(other, own, before, b"");
    (hello, |answer: &[u8]| Some(begun.answered(answer)?.1))
}

/// What a browser that has the digits shows, and what it expects to be shown.
pub fn proves(given: &Given<'_>, mine: &Share, theirs: &[u8; 32]) -> Option<Proof> {
    given.proven_by(mine, theirs)
}

pub fn ask(path: &str, body: bool) -> What {
    let (method, path) = (
        if body { "POST" } else { "GET" }.to_owned(),
        path.to_owned(),
    );
    What::Ask(Ask {
        method,
        path,
        heads: Heads::new(),
        body,
    })
}

/// What came of one call.
#[derive(Default, Debug)]
pub struct Got {
    pub status: u16,
    pub bytes: Vec<u8>,
    pub after: Option<Heads>,
    pub was_cancelled: bool,
}

impl Browser {
    pub const fn on(line: Line, says: mpsc::Sender<Bytes>, hears: mpsc::Receiver<Bytes>) -> Self {
        Self {
            line,
            says,
            hears,
            last: 0,
            aside: VecDeque::new(),
        }
    }

    pub async fn say(&mut self, stream: u32, what: What) {
        let sealed = self
            .line
            .says
            .seal(&Frame { stream, what }.to_bytes())
            .unwrap();
        self.says.send(sealed.into()).await.unwrap();
    }

    /// What comes next, of whatever call.
    pub async fn hear(&mut self) -> Frame {
        match self.aside.pop_front() {
            Some(frame) => frame,
            None => self.comes().await,
        }
    }

    async fn comes(&mut self) -> Frame {
        let sealed = tokio::time::timeout(Duration::from_secs(5), self.hears.recv());
        let plain = self.line.hears.open(sealed.await.unwrap().unwrap().into());
        Frame::of(plain.unwrap().into()).unwrap()
    }

    /// Whether something came for a call that was not waited for, and was not taken yet.
    pub fn has_heard_of_others(&self) -> bool {
        !self.aside.is_empty()
    }

    /// What comes next of one of `streams`.
    async fn hear_of(&mut self, streams: &[u32]) -> Frame {
        let is_of = |frame: &Frame| streams.contains(&frame.stream);
        if let Some(at) = self.aside.iter().position(is_of) {
            return self.aside.remove(at).unwrap();
        }
        loop {
            let frame = self.comes().await;
            if is_of(&frame) {
                return frame;
            }
            self.aside.push_back(frame);
        }
    }

    /// Hear until each of `streams` is over, using what comes at once.
    pub async fn all_of(&mut self, streams: &[u32]) -> BTreeMap<u32, Got> {
        let mut all: BTreeMap<u32, Got> = BTreeMap::new();
        let is_over = |got: &Got| got.after.is_some() || got.was_cancelled;
        while !streams.iter().all(|n| all.get(n).is_some_and(is_over)) {
            let Frame { stream, what } = self.hear_of(streams).await;
            let got = all.entry(stream).or_default();
            match what {
                What::Answer(answer) => got.status = answer.status,
                What::Body(piece) => {
                    got.bytes.extend_from_slice(&piece);
                    self.say(stream, What::More(u32::try_from(piece.len()).unwrap()))
                        .await;
                }
                What::End(after) => got.after = Some(after),
                What::Cancel => got.was_cancelled = true,
                What::Ask(_) | What::More(_) => {}
            }
        }
        all
    }

    /// Whether the line ends.
    pub async fn is_over(mut self) -> bool {
        let ends = async { while self.hears.recv().await.is_some() {} };
        tokio::time::timeout(Duration::from_secs(5), ends)
            .await
            .is_ok()
    }

    /// The number of the next call.
    pub const fn next(&mut self) -> u32 {
        self.last += 1;
        self.last
    }

    /// A call with a JSON body and its answer, whole.
    pub async fn call(&mut self, method: &str, path: &str, body: &Value) -> (u16, Value) {
        let (stream, has_body) = (self.next(), !body.is_null());
        let asked = What::Ask(Ask {
            method: method.to_owned(),
            path: format!("/__cdeck/api/{path}"),
            heads: vec![("content-type".to_owned(), "application/json".to_owned())],
            body: has_body,
        });
        self.say(stream, asked).await;
        if has_body {
            self.say(stream, What::Body(body.to_string().into())).await;
            self.say(stream, What::End(Heads::new())).await;
        }
        let got = self.all_of(&[stream]).await.remove(&stream).unwrap();
        let said = serde_json::from_slice(&got.bytes).unwrap_or_default();
        (got.status, said)
    }
}
