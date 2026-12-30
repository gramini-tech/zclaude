//! A session for a front end that speaks AG-UI: where it stands, then what happens in it. Whoever
//! reconnects calls again and is told anew, so nothing is kept here of who has seen what.

use bytes::Bytes;
use futures_util::stream::{self, Stream, StreamExt as _};
use serde_json::json;

use super::{BEAT, Following, PIECE, Piece, Sessions};
use crate::agui::event::{Event as Told, Kind, Message, Object};
use crate::agui::screen::Screen;
use crate::agui::tell::{OURS, Teller};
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
struct Record {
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

    /// All that happened, told, and what a viewer sees of it who wants what came after `after`.
    fn told(&self, after: u64) -> Result<(Teller, Vec<Told>), LogError> {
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
        let mut again = screen.again();
        for told in &mut again {
            begin_after(told, after);
        }
        Ok((teller, again))
    }
}

fn show(screen: &mut Screen, told: Vec<Told>) {
    for one in told {
        if let Err(rule) = screen.take(one) {
            tracing::warn!(%rule, "an event was told against the standard");
        }
    }
}

/// Leave out of a snapshot the messages up to event `after`, and say how many those are.
fn begin_after(told: &mut Told, after: u64) {
    let Kind::MessagesSnapshot { messages } = &mut told.is else {
        return;
    };
    let all = messages.len();
    messages.retain(|message| seq_of(message) > after);
    let marks = json!({ "after": after, "before": all.saturating_sub(messages.len()) });
    told.metadata = Some(Object::from_iter([(OURS.to_owned(), marks)]));
}

fn seq_of(message: &Message) -> u64 {
    let ours = message.metadata.as_ref().and_then(|marks| marks.get(OURS));
    ours.and_then(|marks| marks["seq"].as_u64())
        .unwrap_or(u64::MAX)
}

/// One viewer, between two pieces.
struct Viewer {
    record: Record,
    following: Following,
    teller: Teller,
}

impl Viewer {
    /// `None` when the log can no longer be read.
    async fn next(mut self) -> Option<(Bytes, Self)> {
        match self.following.next().await? {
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
                    (sent(&teller.take(), teller.seq()), teller)
                })
                .await;
                self.teller = teller;
                Some((told, self))
            }
            Piece::Word(word) => {
                self.teller.word(&word);
                let told = sent(&self.teller.take(), self.teller.seq());
                Some((told, self))
            }
            quiet @ Piece::Quiet => Some((quiet.to_bytes(), self)),
        }
    }
}

/// As server-sent events, each with the number of the event of the log that it was told of.
fn sent(told: &[Told], seq: u64) -> Bytes {
    let lines = told.iter().filter_map(|one| {
        let data = serde_json::to_string(one).ok()?;
        Some(format!("id: {seq}\ndata: {data}\n\n"))
    });
    lines.collect::<String>().into()
}

impl Sessions {
    /// The session in AG-UI: a run and the snapshots of what was said after event `after` and of
    /// its state, then what happens.
    pub async fn view(
        &self,
        id: &SessionId,
        after: u64,
    ) -> Result<impl Stream<Item = Bytes> + Send + use<>, ApiError> {
        let record = Record {
            id: id.clone(),
            home: self.home.clone(),
            env: self.env.clone(),
        };
        let reading = record.clone();
        let (teller, first) = pool::blocking(move || reading.told(after)).await?;
        let viewer = Viewer {
            following: self.hear(id, teller.seq(), BEAT)?,
            record,
            teller,
        };
        let first = sent(&first, viewer.teller.seq());
        Ok(stream::iter([first]).chain(stream::unfold(viewer, Viewer::next)))
    }
}
