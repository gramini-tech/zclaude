//! A session for a front end that speaks AG-UI: where it stands, then what happens in it. Whoever
//! reconnects calls again and is told anew, so nothing is kept here of who has seen what.

use bytes::Bytes;
use futures_util::stream::{self, Stream, StreamExt as _};
use serde_json::{Value, json};

use super::following::{Following, PIECE, Piece};
use super::{BEAT, Sessions};
use crate::agui::event::{Event as Told, Message};
use crate::agui::screen::{Screen, seq_of};
use crate::agui::tell::Teller;
use crate::harness::seen::Seen;
use crate::model::api::ApiError;
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::model::pool;
use crate::session::event::Event;
use crate::session::ids::SessionId;
use crate::session::log::{self, LogError, Tail};

/// Where a session's events are read again when one of them changes what came before it.
#[derive(Clone)]
pub(super) struct Record {
    id: SessionId,
    home: Home,
    env: Env,
}

impl Record {
    /// Its events, one after another, with what they point to.
    fn events(&self) -> Result<impl Iterator<Item = Result<Event, LogError>> + use<>, LogError> {
        let (opened, _) = log::ends(&log::dir_of(&self.home, &self.id)?, 0)?;
        let mut seen = Seen::of(opened, self.home.clone(), self.env.clone());
        let mut tail = Tail::of(&self.home, &self.id, 0)?;
        let events = std::iter::from_fn(move || tail.event().transpose());
        Ok(events.map(move |event| event.map(|event| seen.event(event))))
    }

    fn upto(&self, seq: u64) -> Vec<Event> {
        let is_before = |event: &Event| event.seq <= seq;
        let events = self.events().and_then(|events| {
            let wanted = events.take_while(|event| event.as_ref().is_ok_and(is_before));
            wanted.collect()
        });
        events.unwrap_or_else(|error| {
            tracing::warn!(%error, "a session that went back could not be read again");
            Vec::new()
        })
    }

    /// All that happened, told, and the screen that it gives.
    pub(super) fn screen(&self) -> Result<(Teller, Screen), LogError> {
        let mut teller = Teller::of(&self.id);
        let mut screen = Screen::default();
        for event in self.events()? {
            let event = event?;
            teller.event(&event, &|| self.upto(event.seq));
            if event.seq.is_multiple_of(PIECE as u64) {
                show(&mut screen, teller.take());
            }
        }
        show(&mut screen, teller.take());
        Ok((teller, screen))
    }
}

fn show(screen: &mut Screen, told: Vec<Told>) {
    for one in told {
        if let Err(rule) = screen.take(one) {
            tracing::warn!(%rule, "an event was told against the standard");
        }
    }
}

/// One viewer, between two pieces.
pub(super) struct Viewer {
    record: Record,
    following: Following,
    teller: Teller,
}

impl Viewer {
    /// What is told next: nothing, after a while of quiet. `None` when the log can no longer be read.
    pub(super) async fn next(mut self) -> Option<(Vec<Told>, Self)> {
        let told = match self.following.next().await? {
            Piece::Events(lines) => {
                let record = self.record.clone();
                let mut teller = self.teller;
                let (told, teller) = pool::blocking(move || {
                    for (_, line) in lines {
                        match serde_json::from_slice::<Event>(&line) {
                            Ok(event) => teller.event(&event, &|| record.upto(event.seq)),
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
        let (_, screen) = self.record(id).screen()?;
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

    /// Whoever sees from now on what comes after what `teller` has told of `record`.
    pub(super) fn viewer(&self, record: Record, teller: Teller) -> Result<Viewer, ApiError> {
        let following = self.hear(&record.id, teller.seq(), BEAT)?;
        Ok(Viewer {
            record,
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
        let (teller, screen) = pool::blocking(move || reading.screen()).await?;
        let viewer = self.viewer(record, teller)?;
        let from = most.map_or(0, |most| viewer.teller.seq().saturating_sub(most));
        let first = viewer.sent(&screen.again(after.max(from)));
        let rest = stream::unfold(viewer, async |viewer| {
            let (told, viewer) = viewer.next().await?;
            Some((viewer.sent(&told), viewer))
        });
        Ok(stream::iter([first]).chain(rest))
    }
}
