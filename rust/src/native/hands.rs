//! Does what there is to do in a session, one thing after the other.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use tokio::sync::Notify;

use super::cancel::Cancel;
use super::{tools, turn, wake};
use crate::session::ask::Ask;
use crate::session::ids::CallId;
use crate::session::journal::Journal;
use crate::session::log::LogError;

/// So long after the last work the person is told that the session waits for them.
const IDLE: Duration = Duration::from_mins(1);

pub(super) struct Hands {
    pub inner: turn::Loop,
    /// The question that the worker before this one stood still for.
    pub open: Option<(CallId, Ask)>,
    pub wakes: wake::Wakes,
    pub journal: Arc<Journal>,
    /// Told when there may be something to do.
    pub wake: Arc<Notify>,
    pub cancel: Arc<Mutex<Cancel>>,
    /// Set when the person wants the window rolled.
    pub wished: Arc<AtomicBool>,
}

impl Hands {
    /// Work for as long as the session is open here.
    pub async fn work(mut self) {
        // Nothing was done here yet, so nobody waits for the person.
        let mut is_told = true;
        loop {
            tokio::select! {
                () = self.wake.notified() => {}
                () = self.wakes.due() => {}
                () = tokio::time::sleep(IDLE), if !is_told => {
                    self.inner.waits_for_the_person();
                    is_told = true;
                    continue;
                }
            }
            is_told = false;
            if let Err(error) = self.do_all().await {
                // The log cannot be written or read: nothing may go on without it.
                tracing::error!(%error, "the session stops");
                return;
            }
        }
    }

    /// Do whatever there is to do now.
    async fn do_all(&mut self) -> Result<(), LogError> {
        let mut was_stopped = false;
        loop {
            let now = self.cancel(was_stopped);
            if let Some((call, ask)) = self.open.take() {
                tools::ask::wait_on(call, ask, &self.journal, &now).await?;
            }
            if !self.has_done(&now).await? {
                return Ok(());
            }
            was_stopped = now.is_cancelled();
        }
    }

    /// A stop may have come since the work was asked for, and counts; one that has had its effect
    /// does not.
    fn cancel(&self, was_stopped: bool) -> Cancel {
        let mut at = self.cancel.lock().unwrap_or_else(PoisonError::into_inner);
        if was_stopped {
            let _ = std::mem::take(&mut *at);
        }
        at.clone()
    }

    /// Do the next thing; whether there was one.
    async fn has_done(&mut self, now: &Cancel) -> Result<bool, LogError> {
        if !self.journal.unanswered().is_empty() {
            self.inner.turn(now).await?;
            return Ok(true);
        }
        if self.wished.load(Ordering::SeqCst) {
            self.inner.compact(now).await?;
            return Ok(true);
        }
        self.has_heard().await
    }

    /// Whether something was said that begins a turn.
    async fn has_heard(&mut self) -> Result<bool, LogError> {
        let is_said = self.inner.hear_of_jobs()? || self.inner.hear_of_items()?;
        Ok(is_said || self.wakes.say().await?)
    }
}
