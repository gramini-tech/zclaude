//! The news between two machines. Each asks the other on its line for what it lacks: of that machine
//! itself, and of those that it does not reach on its own. So nothing is sent twice, and a machine
//! that only a third one reaches is known all the same.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use futures_util::stream::{self, Stream, StreamExt as _};
use serde_json::json;
use tokio::sync::{mpsc, watch};
use tokio::time::Instant;
use tonic::{Status, Streaming};

use super::Links;
use super::gate::{KNOCK, tell_decks};
use super::line::Line;
use super::own::{IS, LINES, SESSION};
use crate::fleet::rows::{News, Upto};
use crate::router::server::Router;
use crate::wire::made::Rows;
use crate::wire::made::fleet_client::FleetClient;
use crate::wire::over::{MOST, Over};

/// The wait before a machine is asked again that broke off while its line stands.
const AGAIN: Duration = Duration::from_secs(1);

/// What another machine wants to be told, and how far it was.
struct Telling {
    news: Arc<News>,
    asks: Streaming<Rows>,
    changed: watch::Receiver<()>,
    upto: BTreeMap<String, Upto>,
    /// Not before this: many changes within a moment are one message.
    next: Instant,
    gap: Duration,
}

impl Telling {
    /// The next message; `None` when the other side has gone.
    async fn next(mut self) -> Option<(Result<Rows, Status>, Self)> {
        loop {
            self.changed.borrow_and_update();
            let rows = self.news.newer(&mut self.upto);
            if !rows.is_empty() {
                let told = Rows {
                    rows,
                    have: Vec::new(),
                };
                self.next = Instant::now() + self.gap;
                return Some((Ok(told), self));
            }
            tokio::select! {
                asked = self.asks.message() => self.wants(asked.ok()??),
                changed = self.changed.changed() => {
                    changed.ok()?;
                    tokio::time::sleep_until(self.next).await;
                }
            }
        }
    }

    fn wants(&mut self, asked: Rows) {
        for seen in &asked.have {
            self.news.outlive(seen);
        }
        let upto = asked.have.into_iter();
        self.upto = upto
            .map(|seen| (seen.machine, (seen.born, seen.n)))
            .collect();
    }
}

impl Links {
    /// Tell another machine what it asks for, as long as it does.
    pub(super) fn tells(
        &self,
        asks: Streaming<Rows>,
    ) -> impl Stream<Item = Result<Rows, Status>> + Send + use<> {
        let telling = Telling {
            news: Arc::clone(&self.news),
            asks,
            changed: self.news.changes(),
            upto: BTreeMap::new(),
            next: Instant::now(),
            gap: self.pace.gap,
        };
        stream::unfold(telling, Telling::next)
    }

    /// Ask the machine of `line` for its news as long as line `n` is the one.
    pub(super) async fn hears(&self, line: &Line, router: &Router, n: u64, over: Over) {
        let client = FleetClient::new(over);
        let mut client = client.max_decoding_message_size(MOST);
        while line.is_the(n) {
            let (ask, asks) = mpsc::channel(1);
            let asks = stream::unfold(asks, |mut asks| async { Some((asks.recv().await?, asks)) });
            let mut moved = self.moved.subscribe();
            // There is room for one: nobody has taken it yet.
            let _ = ask.try_send(self.wants_of(line));
            let answer = client.murmur(asks).await;
            let mut told = match answer {
                Ok(answer) => answer.into_inner(),
                Err(why) => {
                    tracing::debug!(%why, "a machine told no news");
                    tokio::time::sleep(AGAIN).await;
                    continue;
                }
            };
            loop {
                tokio::select! {
                    rows = told.next() => match rows {
                        Some(Ok(rows)) => self.heard(line, router, rows),
                        _ => break,
                    },
                    _ = moved.changed() => if ask.send(self.wants_of(line)).await.is_err() { break },
                }
            }
            tokio::time::sleep(AGAIN).await;
        }
    }

    /// What is asked of the machine of `line`.
    fn wants_of(&self, line: &Line) -> Rows {
        let from = line.peer().machine;
        let state = self.state();
        let others = state.lines.iter();
        let mut of: Vec<String> = others
            .filter(|(machine, line)| **machine == from || !line.is_up())
            .map(|(machine, _)| machine.clone())
            .collect();
        drop(state);
        // Of this one too, so that the other can say that it knows of a later start.
        of.extend(self.me());
        Rows {
            rows: Vec::new(),
            have: self.news.have(&of),
        }
    }

    fn heard(&self, line: &Line, router: &Router, told: Rows) {
        line.is_heard();
        let shown = told
            .rows
            .iter()
            .filter(|row| row.what == IS || row.what == LINES || row.what.starts_with(SESSION));
        let is_shown = shown.count() > 0;
        let knocks: Vec<_> = told
            .rows
            .iter()
            .filter(|row| row.what.starts_with(KNOCK))
            .collect();
        if !knocks.is_empty() {
            tell_decks(router);
        }
        // An empty one says that it is over.
        let asking = knocks
            .iter()
            .filter_map(|row| serde_json::from_slice(&row.value).ok());
        asking.for_each(|knock| self.tell_of(&knock));
        for machine in self.news.take(told.rows) {
            if is_shown {
                let event = json!({ "kind": "machine", "machine": machine });
                router.control.events.emit(event);
            }
        }
    }
}
