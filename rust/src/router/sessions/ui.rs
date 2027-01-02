//! A session for a front end that speaks AG-UI: where it stands, then what happens in it. Whoever
//! reconnects calls again and is told anew, so nothing is kept here of who has seen what.

use bytes::Bytes;
use futures_util::stream::{self, Stream, StreamExt as _};
use serde_json::{Value, json};

use super::following::{Following, Piece};
use super::record::Record;
use super::{BEAT, Sessions};
use crate::agui::event::{Event as Told, Message};
use crate::agui::screen::seq_of;
use crate::agui::tell::Teller;
use crate::model::api::ApiError;
use crate::model::pool;
use crate::session::event::Event;
use crate::session::ids::SessionId;

/// One viewer, between two pieces.
pub(super) struct Viewer {
    record: Record,
    /// The event from which on it is told.
    from: u64,
    following: Following,
    teller: Teller,
}

impl Viewer {
    /// What is told next: nothing, after a while of quiet. `None` when the log can no longer be read.
    pub(super) async fn next(mut self) -> Option<(Vec<Told>, Self)> {
        let told = match self.following.next().await? {
            Piece::Events(lines) => {
                let (record, from) = (self.record.clone(), self.from);
                let mut teller = self.teller;
                let (told, teller) = pool::blocking(move || {
                    for (_, line) in lines {
                        match serde_json::from_slice::<Event>(&line) {
                            Ok(event) => teller.event(&event, &|| record.upto(event.seq, from)),
                            Err(error) => tracing::warn!(%error, "an event could not be read"),
                        }
                    }
                    (teller.take(), teller)
                })
                .await;
                self.teller = teller;
                told
            }
            Piece::Word(word) => {
                self.teller.word(&word);
                self.teller.take()
            }
            Piece::Quiet => Vec::new(),
        };
        Some((told, self))
    }

    /// `told` as server-sent events, each with the number of the event of the log that it was told of.
    pub(super) fn sent(&self, told: &[Told]) -> Bytes {
        if told.is_empty() {
            return Piece::Quiet.to_bytes();
        }
        let seq = self.teller.seq();
        let lines = told.iter().filter_map(|one| {
            let data = serde_json::to_string(one).ok()?;
            Some(format!("id: {seq}\ndata: {data}\n\n"))
        });
        lines.collect::<String>().into()
    }
}

impl Sessions {
    /// The messages of a session that began after event `after` and not after event `upto`.
    pub fn messages(&self, id: &SessionId, after: u64, upto: u64) -> Result<Value, ApiError> {
        let screen = self.record(id).stretch(after, upto)?;
        let is_in =
            |message: &&Message| seq_of(message).is_some_and(|seq| seq > after && seq <= upto);
        let messages: Vec<&Message> = screen.messages().iter().filter(is_in).collect();
        Ok(json!({ "messages": messages }))
    }

    pub(super) fn record(&self, id: &SessionId) -> Record {
        Record {
            id: id.clone(),
            home: self.home.clone(),
            env: self.env.clone(),
        }
    }

    /// Whoever sees from now on what comes after what `teller` has told of `record` since `from`.
    pub(super) fn viewer(
        &self,
        record: Record,
        from: u64,
        teller: Teller,
    ) -> Result<Viewer, ApiError> {
        let following = self.hear(&record.id, teller.seq(), BEAT)?;
        Ok(Viewer {
            record,
            from,
            following,
            teller,
        })
    }

    /// The session in AG-UI: a run and the snapshots of what was said after event `after` and of
    /// its state, then what happens. `most`: of a long session no more than its last so many events.
    pub async fn view(
        &self,
        id: &SessionId,
        after: u64,
        most: Option<u64>,
    ) -> Result<impl Stream<Item = Bytes> + Send + use<>, ApiError> {
        let record = self.record(id);
        let reading = record.clone();
        let most = most.unwrap_or(u64::MAX);
        let late = move || reading.late(most, after);
        let (from, teller, screen) = pool::blocking(late).await?;
        let viewer = self.viewer(record, from, teller)?;
        let first = viewer.sent(&screen.again(from));
        let rest = stream::unfold(viewer, async |viewer| {
            let (told, viewer) = viewer.next().await?;
            Some((viewer.sent(&told), viewer))
        });
        Ok(stream::iter([first]).chain(rest))
    }
}
