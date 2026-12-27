//! Sitting down at a session: its log is opened, and brought up to what Claude Code's record holds.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use tokio::time::Instant;

use super::Sitting;
use crate::harness;
use crate::harness::claude_code::seat::clerk::{Desk, Place};
use crate::harness::claude_code::transcript::{self, Calls, Line, Record};
use crate::harness::claude_code::uuid_of;
use crate::model::pool::blocking;
use crate::session::event::{Body, Opened, Stop, TurnEnd};
use crate::session::ids::SessionId;
use crate::session::journal::Journal;
use crate::session::log::{self, LogError, Writer};

/// The session on the deck that Claude Code knows as `uuid`.
fn known_as(desk: &Desk, uuid: &str) -> SessionId {
    let dirs = std::fs::read_dir(desk.home.sessions())
        .into_iter()
        .flatten();
    dirs.flatten()
        .filter_map(|dir| dir.file_name().into_string().ok())
        .find(|name| uuid_of(name) == uuid)
        .map_or_else(|| SessionId(uuid.to_owned()), SessionId)
}

fn opened(desk: &Desk, id: SessionId, cwd: &Path) -> Opened {
    let harness = harness::Harness::id(&crate::harness::claude_code::ClaudeCode);
    Opened {
        profile: Some(desk.profile.clone()),
        ..Opened::here(id, harness, cwd.to_owned())
    }
}

/// The log of the session that is to be at this place, begun when there is none.
fn log_at(desk: &Desk, place: &Place) -> Result<Journal, LogError> {
    let id = known_as(desk, &place.uuid);
    match Journal::resume(&desk.home, &id) {
        Err(LogError::Missing(_)) => {
            let opened = opened(desk, id.clone(), &place.cwd);
            drop(Writer::open(&desk.home, opened)?);
            Journal::resume(&desk.home, &id)
        }
        Err(held @ LogError::Held { .. }) => {
            log::want(&desk.home, &id)?;
            Err(held)
        }
        other => other,
    }
}

impl Sitting {
    /// Open the session's log, and bring it up to what the record holds.
    pub async fn down(desk: &Desk, place: &Place) -> Result<Self, LogError> {
        let (desk, place) = (desk.clone(), place.clone());
        // A record can be long.
        let mut sitting = blocking(move || Self::brought_up(&desk, &place)).await?;
        sitting.meet_daemon().await;
        Ok(sitting)
    }

    fn brought_up(desk: &Desk, place: &Place) -> Result<Self, LogError> {
        let journal = log_at(desk, place)?;
        journal.sits_in(desk.hands.place())?;
        let mut sitting = Self::with(desk, place, journal)?;
        // Whoever waited is gone, and so is the turn that was under way.
        sitting.journal.void_all()?;
        sitting.read_past(place.had)?;
        Ok(sitting)
    }

    fn with(desk: &Desk, place: &Place, journal: Journal) -> Result<Self, LogError> {
        let (uuid, events) = (place.uuid.clone(), journal.events()?);
        let record = Record::of(uuid, &desk.home, &desk.env, &place.cwd, &events);
        Ok(Self {
            desk: desk.clone(),
            journal: Arc::new(journal),
            attended: None,
            ask_daemon: Instant::now(),
            record: record.in_file(&place.record),
            calls: Calls::default(),
            agents: HashMap::new(),
            asks: HashMap::new(),
            given: vec![],
            read: 0,
            unread: None,
            last: None,
            forget: None,
            stopping: None,
            stands: None,
            answered: None,
        })
    }

    /// Take in the record. Its first `had` bytes were there before anybody sat here.
    fn read_past(&mut self, had: u64) -> Result<(), LogError> {
        let mut is_old = true;
        while let Some(line) = self.record.next()? {
            if is_old && line.from >= had {
                is_old = false;
                self.journal.end(None, self.old_end())?;
            }
            if is_old {
                self.end_of_old_turn(&line)?;
            }
            self.took(&line)?;
        }
        // Its last turn is one of the past, or came to its end before anybody sat here.
        if is_old || (self.unread.is_none() && self.old_end() == TurnEnd::Done) {
            self.unread = None;
            self.journal.end(None, self.old_end())?;
        }
        Ok(())
    }

    /// Before a prompt of the past: the turn that it came after is over.
    fn end_of_old_turn(&self, line: &Line) -> Result<(), LogError> {
        let is_said = matches!(transcript::meaning(&line.value), Some(Body::Said { .. }));
        if is_said && !matches!(self.last, Some((Stop::Calls, _))) {
            let at = transcript::at_ms(&line.value);
            self.journal.end_at(Some(at), None, self.old_end())?;
        }
        Ok(())
    }
}
