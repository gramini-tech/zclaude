//! What happened in a session, read for whoever shows it. Of a long one only the last events are
//! shown: of those before them it is read where the session stands, and another harness's own record
//! is not opened for them at all.

use crate::agui::event::Event as Told;
use crate::agui::screen::Screen;
use crate::agui::tell::Teller;
use crate::harness::seen::{self, Seen};
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::session::event::{Author, Body, Event};
use crate::session::ids::SessionId;
use crate::session::log::{self, LogError, Tail};

use super::following::PIECE;

/// So many events before those that are wanted are told too: what a call gave is told with the name
/// of the call.
const AHEAD: u64 = 64;

/// Where a session's events are read, and read again when one of them changes what came before it.
#[derive(Clone)]
pub(super) struct Record {
    pub id: SessionId,
    pub home: Home,
    pub env: Env,
}

/// The events of a log, one after another. What a line points to is read from event `begin` on, and
/// before it up to the first words of the person, which give the session its name.
struct Lines {
    tail: Tail,
    seen: Seen,
    begin: u64,
    has_name: bool,
}

impl Lines {
    /// The next event; `None`: one that only points to what is not read.
    fn event(&mut self, line: &[u8]) -> Result<Option<Event>, LogError> {
        if self.is_past() && self.has_name && seen::points(line) {
            return Ok(None);
        }
        let event = self.seen.event(self.tail.event_in(line)?);
        let is_by_you = |by: &Author| matches!(by, Author::Owner { .. });
        self.has_name |= matches!(&event.body, Body::Said { by, .. } if is_by_you(by));
        Ok(Some(event))
    }

    /// Whether the line that was taken last lies before those that are told.
    const fn is_past(&self) -> bool {
        self.tail.seq() <= self.begin
    }
}

/// A session told from some event on.
struct Telling {
    lines: Lines,
    teller: Teller,
    screen: Screen,
    has_begun: bool,
}

impl Telling {
    fn take(&mut self, event: &Event, past: &dyn Fn() -> Vec<Event>) {
        if self.lines.is_past() {
            self.teller.past(event, past);
            return;
        }
        self.begins();
        self.teller.event(event, past);
        if event.seq.is_multiple_of(PIECE as u64) {
            self.shows();
        }
    }

    fn begins(&mut self) {
        if !std::mem::replace(&mut self.has_begun, true) {
            self.teller.begins();
        }
    }

    fn shows(&mut self) {
        show(&mut self.screen, self.teller.take());
    }
}

fn show(screen: &mut Screen, told: Vec<Told>) {
    for one in told {
        if let Err(rule) = screen.take(one) {
            tracing::warn!(%rule, "an event was told against the standard");
        }
    }
}

impl Record {
    fn lines(&self, from: u64) -> Result<Lines, LogError> {
        let (opened, _) = log::ends(&log::dir_of(&self.home, &self.id)?, 0)?;
        Ok(Lines {
            tail: Tail::of(&self.home, &self.id, 0)?,
            seen: Seen::of(opened, self.home.clone(), self.env.clone()),
            begin: from.saturating_sub(AHEAD),
            has_name: false,
        })
    }

    /// Its last `most` events and no older ones than those after `after`, told: the event after which
    /// they begin comes with them.
    pub fn late(&self, most: u64, after: u64) -> Result<(u64, Teller, Screen), LogError> {
        let last = log::last_seq(&log::dir_of(&self.home, &self.id)?)?;
        let from = last.saturating_sub(most).max(after);
        let (teller, screen) = self.screen(from)?;
        Ok((from, teller, screen))
    }

    /// Its events up to `seq`; before `from` those that only point elsewhere are as they stand.
    pub fn upto(&self, seq: u64, from: u64) -> Vec<Event> {
        let events = self.lines(from).and_then(|mut lines| {
            let mut events = Vec::new();
            let mut line = Vec::new();
            while lines.tail.seq() < seq && lines.tail.line_into(&mut line)? {
                let event = lines.event(&line)?;
                events.push(event.map_or_else(|| lines.tail.event_in(&line), Ok)?);
            }
            Ok(events)
        });
        events.unwrap_or_else(|error| {
            tracing::warn!(%error, "a session that went back could not be read again");
            Vec::new()
        })
    }

    /// What happened after event `from`, told, and the screen that it gives.
    pub fn screen(&self, from: u64) -> Result<(Teller, Screen), LogError> {
        let mut telling = self.telling(from, u64::MAX)?;
        telling.begins();
        telling.shows();
        Ok((telling.teller, telling.screen))
    }

    /// The screen of what happened after event `from` and not after `upto`, with the answers that came
    /// later.
    pub fn stretch(&self, from: u64, upto: u64) -> Result<Screen, LogError> {
        let mut telling = self.telling(from, upto)?;
        let mut line = Vec::new();
        while telling.lines.tail.line_into(&mut line)? {
            if log::answers(&line) {
                let answer = telling.lines.tail.event_in(&line)?;
                telling.teller.event(&answer, &Vec::new);
            }
        }
        telling.shows();
        Ok(telling.screen)
    }

    fn telling(&self, from: u64, upto: u64) -> Result<Telling, LogError> {
        let mut telling = Telling {
            lines: self.lines(from)?,
            teller: Teller::of(&self.id),
            screen: Screen::default(),
            has_begun: false,
        };
        let mut line = Vec::new();
        while telling.lines.tail.seq() < upto && telling.lines.tail.line_into(&mut line)? {
            if let Some(event) = telling.lines.event(&line)? {
                telling.take(&event, &|| self.upto(event.seq, from));
            }
        }
        Ok(telling)
    }
}

#[cfg(test)]
#[path = "record_tests.rs"]
mod tests;
