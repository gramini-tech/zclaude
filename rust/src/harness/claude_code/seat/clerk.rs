//! Who keeps the seat: is told what the hooks say, and goes with the person from one session to the next.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{mpsc, oneshot};
use tokio::time::Instant;

use super::handed::{Noted, Speaks};
use super::sitting::{Order, Sitting};
use super::{Hands, Heard};
use crate::harness::claude_code::{text, uuid_of};
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::session::event::{Body, Fault, TurnEnd};
use crate::session::ids::SessionId;
use crate::session::log::LogError;

/// How often it is looked what the record has gained.
const LOOK: Duration = Duration::from_millis(500);
/// How often a session that somebody else has open is tried.
const AGAIN: Duration = Duration::from_secs(5);

/// A session that Claude Code has open.
#[derive(Debug, Clone)]
pub struct Place {
    pub uuid: String,
    pub cwd: PathBuf,
    pub record: PathBuf,
    /// How long the record was when it was opened: what comes after that happens now.
    pub had: u64,
}

/// What every session at this seat is opened with.
#[derive(Clone)]
pub struct Desk {
    pub home: Home,
    pub env: Env,
    pub profile: String,
    pub hands: Arc<dyn Hands>,
    pub orders: mpsc::UnboundedSender<(SessionId, Order)>,
    /// For the next hook that the model hears.
    pub noted: Noted,
    pub speaks: Speaks,
}

struct Clerk {
    desk: Desk,
    sitting: Option<Sitting>,
    /// What to sit at as soon as nobody else has it open, and when to try.
    next: Option<(Place, Instant)>,
    /// What was handed over and is not in the log yet: a session where nothing was said has none.
    owed: Vec<Body>,
}

pub async fn work(
    desk: Desk,
    mut hooked: mpsc::UnboundedReceiver<Heard>,
    mut ordered: mpsc::UnboundedReceiver<(SessionId, Order)>,
    mut left: oneshot::Receiver<()>,
) {
    let mut clerk = Clerk {
        desk,
        sitting: None,
        next: None,
        owed: vec![],
    };
    loop {
        let done = tokio::select! {
            Some(heard) = hooked.recv() => clerk.hear(heard).await,
            Some((id, order)) = ordered.recv() => clerk.carry_out(&id, order).await,
            _ = &mut left => break,
            () = tokio::time::sleep(LOOK) => clerk.look().await,
        };
        if let Err(error) = done {
            // The log cannot be written: the person's own session goes on without it.
            tracing::error!(%error, "the session is not on the deck any more");
            clerk.sitting = None;
            clerk.desk.speaks.is(None);
        }
    }
    if let Err(error) = clerk.get_up().await {
        tracing::error!(%error, "the session's end could not be written");
    }
}

impl Clerk {
    async fn hear(&mut self, heard: Heard) -> Result<(), LogError> {
        let Heard { event, told, asks } = heard;
        let uuid = text(&event, "session_id");
        let is_here = self.sitting.as_ref().is_some_and(|s| s.is_at(uuid));
        let kind = text(&event, "hook_event_name");
        match (kind, &mut self.sitting) {
            // Also after a compaction, which is the same session.
            ("SessionStart", _) if !is_here => {
                self.get_up().await?;
                let record = PathBuf::from(text(&event, "transcript_path"));
                let place = Place {
                    uuid: uuid_of(uuid),
                    cwd: text(&event, "cwd").into(),
                    had: std::fs::metadata(&record).map_or(0, |file| file.len()),
                    record,
                };
                self.next = Some((place, Instant::now()));
                self.look().await?;
            }
            ("SessionEnd", _) if is_here => self.get_up().await?,
            ("Stop", Some(sitting)) if is_here => {
                sitting
                    .turn_ended(TurnEnd::Done, text(&event, "last_assistant_message"))
                    .await?;
            }
            ("StopFailure", Some(sitting)) if is_here => {
                let why = [
                    text(&event, "last_assistant_message"),
                    text(&event, "error"),
                ];
                let why = why.into_iter().find(|w| !w.is_empty());
                let fault = Fault::new(why.unwrap_or("The model did not answer."));
                sitting.turn_ended(TurnEnd::Failed(fault), "").await?;
            }
            ("PermissionRequest", Some(sitting)) if is_here => {
                if let Some(stream) = asks {
                    sitting.asked(&event, stream).await?;
                }
            }
            _ => {}
        }
        self.owed.extend(told);
        Ok(())
    }

    async fn carry_out(&mut self, id: &SessionId, order: Order) -> Result<(), LogError> {
        match &mut self.sitting {
            Some(sitting) if sitting.id() == id => sitting.carry_out(order).await,
            _ => Ok(()),
        }
    }

    async fn look(&mut self) -> Result<(), LogError> {
        if let Some((place, at)) = &mut self.next
            && Instant::now() >= *at
        {
            match Sitting::down(&self.desk, place).await {
                Ok(sitting) => {
                    self.sitting = Some(sitting);
                    self.next = None;
                }
                // By its worker, which goes when it has nothing to do, or in another window.
                Err(LogError::Held { .. }) => *at = Instant::now() + AGAIN,
                Err(error) => {
                    self.next = None;
                    return Err(error);
                }
            }
        }
        let Some(sitting) = &mut self.sitting else {
            return Ok(());
        };
        sitting.look().await?;
        if !self.owed.is_empty() && sitting.has_words() {
            sitting.was_told(std::mem::take(&mut self.owed))?;
        }
        Ok(())
    }

    async fn get_up(&mut self) -> Result<(), LogError> {
        self.next = None;
        self.owed.clear();
        self.desk.speaks.is(None);
        match self.sitting.take() {
            Some(sitting) => sitting.leave().await,
            None => Ok(()),
        }
    }
}
