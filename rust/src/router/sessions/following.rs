//! What a reader of a session gets: each event of its log, and the words of a reply on their way.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use tokio::sync::{broadcast, watch};
use tokio::time::Instant;

use super::Line;
use crate::harness::seen::Seen;
use crate::model::pool;
use crate::session::ids::ItemId;
use crate::session::live::Delta;
use crate::session::log::Tail;

/// Events in one piece of the stream.
pub(super) const PIECE: usize = 256;

/// What a reader of a session gets at once.
pub enum Piece {
    /// Events with their numbers, each as its line of JSON.
    Events(Vec<(u64, Vec<u8>)>),
    /// Words on their way; the event that holds them comes later.
    Word(Delta),
    /// Nothing for a while.
    Quiet,
}

impl Piece {
    /// As server-sent events.
    pub(super) fn to_bytes(&self) -> Bytes {
        match self {
            Self::Events(lines) => {
                let mut out = Vec::new();
                for (seq, line) in lines {
                    out.extend_from_slice(format!("id: {seq}\ndata: ").as_bytes());
                    out.extend_from_slice(line);
                    out.extend_from_slice(b"\n\n");
                }
                out.into()
            }
            Self::Word(word) => {
                let data = serde_json::to_string(word).unwrap_or_default();
                format!("event: live\ndata: {data}\n\n").into()
            }
            Self::Quiet => Bytes::from_static(b": alive\n\n"),
        }
    }
}

/// One reader of a session.
pub struct Following {
    beat: Duration,
    /// Away only while a thread reads with it.
    log: Option<(Tail, Seen)>,
    grew: watch::Receiver<u64>,
    words: Words,
    _line: Arc<Line>,
}

impl Following {
    /// Whoever reads the log of `line` on from where `log` stands, and hears at least every `beat`.
    pub(super) fn of(line: Arc<Line>, log: (Tail, Seen), beat: Duration) -> Self {
        Self {
            beat,
            log: Some(log),
            grew: line.grew.subscribe(),
            words: Words {
                come: line.words.subscribe(),
                over: VecDeque::new(),
                held: None,
                gave: Instant::now(),
            },
            _line: line,
        }
    }

    /// `None` when the log can no longer be read. Whoever drops this half way has to follow anew.
    pub async fn next(&mut self) -> Option<Piece> {
        loop {
            // Marked as seen before the file is read, so that what comes during it is not missed.
            self.grew.borrow_and_update();
            let (lines, log) = pool::begin(read(self.log.take()?)).await.ok()?;
            self.log = log;
            if !lines.is_empty() {
                self.words.are_over(&lines);
                return Some(Piece::Events(lines));
            }
            self.log.as_ref()?;
            tokio::select! {
                changed = self.grew.changed() => changed.ok()?,
                word = self.words.next() => {
                    return Some(Piece::Word(self.words.gather(word?).await));
                }
                () = tokio::time::sleep(self.beat) => return Some(Piece::Quiet),
            }
        }
    }
}

type Lines = Vec<(u64, Vec<u8>)>;

/// The next lines of the log, and the log to go on with; none where it can no longer be read.
fn read((mut tail, mut seen): (Tail, Seen)) -> impl FnOnce() -> (Lines, Option<(Tail, Seen)>) {
    move || {
        let mut out = Vec::new();
        while out.len() < PIECE {
            match tail.line() {
                Ok(Some(line)) => out.push((tail.seq(), seen.line(line))),
                Ok(None) => break,
                Err(error) => {
                    tracing::warn!(%error, "a session's log could not be read");
                    return (out, None);
                }
            }
        }
        (out, Some((tail, seen)))
    }
}

/// The words of replies on their way.
struct Words {
    come: broadcast::Receiver<Delta>,
    /// The replies that were last given whole: words of theirs that come after are late.
    over: VecDeque<ItemId>,
    /// Some that came and are of another piece than those that were given last.
    held: Option<Delta>,
    gave: Instant,
}

/// How many replies are remembered as given; more than can be waited for at once.
const OVER: usize = 32;
/// Words that come closer together than this are given as one piece.
const GATHERS: Duration = Duration::from_millis(50);

impl Words {
    fn are_over(&mut self, lines: &Lines) {
        let replies = lines.iter().filter_map(|(_, line)| reply_in(line));
        self.over.extend(replies);
        let many = self.over.len().saturating_sub(OVER);
        self.over.drain(..many);
    }

    /// The log is read first, so a reply may be out before its last words are. `None`: nobody sends any
    /// more.
    async fn next(&mut self) -> Option<Delta> {
        loop {
            let word = match self.held.take() {
                Some(held) => Ok(held),
                None => self.come.recv().await,
            };
            match word {
                Ok(word) if !self.over.contains(&word.item) => return Some(word),
                Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => return None,
            }
        }
    }

    /// `word` with what goes on with it. After a pause it goes out at once.
    async fn gather(&mut self, mut word: Delta) -> Delta {
        let until = self.gave + GATHERS;
        while let Ok(Ok(next)) = tokio::time::timeout_at(until, self.come.recv()).await {
            self.held = word.join(next);
            if self.held.is_some() {
                break;
            }
        }
        self.gave = Instant::now();
        word
    }
}

/// The reply that a line of the log holds whole.
fn reply_in(line: &[u8]) -> Option<ItemId> {
    #[derive(serde::Deserialize)]
    struct Reply {
        id: ItemId,
    }
    const EVENT: &[u8] = b"\"event\":\"replied\"";
    // The kind stands among the first fields, so that a long line is not searched.
    let start = line.get(..160).unwrap_or(line);
    start
        .windows(EVENT.len())
        .any(|at| at == EVENT)
        .then_some(())?;
    serde_json::from_slice::<Reply>(line)
        .ok()
        .map(|reply| reply.id)
}
