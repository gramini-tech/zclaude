//! What comes before a request: whatever was said or set meanwhile is taken in, and there may be a
//! reason for none.

use std::sync::Arc;

use serde_json::json;

use super::{Loop, Mind};
use crate::model::pool::blocking;
use crate::native::boot::Boot;
use crate::native::cancel::Cancel;
use crate::native::gate::hooks::FOLDER;
use crate::native::opinion::rules::Book;
use crate::session::event::{Fault, TurnEnd};
use crate::session::log::LogError;

/// How a folder is added to a session, as hooks know it.
const COMMAND: &str = "slash_command";

pub(super) fn halted(why: &str) -> TurnEnd {
    TurnEnd::Failed(Fault::new(format!("A hook ended the turn: {why}")))
}

impl Loop {
    /// Read the settings, and everything else that a session starts from, again.
    pub(super) async fn reread(&mut self) {
        let places = self.boot.places.clone().with(&self.chosen);
        let env = self.env.clone();
        let role = self.cx.gate.kept.role();
        let read = blocking(move || {
            let mut now = Boot::read(places, &env)?;
            if let Some(role) = role {
                now.take_role(&role, &env);
            }
            let book = Book::read(&now.places).with(&now.taught);
            Ok::<_, Fault>((now, book))
        });
        match read.await {
            Ok((now, book)) => {
                self.cx.gate.renew(&now);
                self.cx.more.set_servers(now.servers.clone());
                self.book = book;
                self.boot = Arc::new(now);
            }
            Err(fault) => tracing::warn!(%fault, "the settings stay as they were"),
        }
    }

    /// Read what has come, and have the hooks and the list know that work goes on; `false` where it
    /// was stopped meanwhile.
    async fn wakes_up(&mut self, cancel: &Cancel) -> Result<bool, LogError> {
        self.catch_up().await?;
        self.looks_around().await;
        let places = &self.boot.places;
        let (had, given) = (places.added.clone(), &places.given);
        let is_other = had != self.chosen.folders || *given != self.chosen.settings;
        if self.cx.gate.take_stale() || is_other {
            self.reread().await;
        }
        let new = self.chosen.folders.iter().filter(|one| !had.contains(one));
        for folder in new {
            let about = || json!({ "directory": folder, "source": COMMAND });
            self.cx.gate.told(FOLDER, COMMAND, about, &self.cx).await;
        }
        self.begin_once().await?;
        if !self.unread.is_empty() {
            self.tries_again()?;
        }
        self.stand_still(cancel).await
    }

    /// Make a request ready; the turn's end where there is to be none.
    pub(super) async fn is_kept(
        &mut self,
        cancel: &Cancel,
        mind: &Mind,
    ) -> Result<Option<TurnEnd>, LogError> {
        loop {
            let held = self.is_held(cancel, mind).await?;
            if held.is_some() {
                return Ok(held);
            }
            self.sets_out().await?;
            // What came while that was told would go along as it stands: without its output, or what is
            // attached to it.
            if !self.has_untold() {
                return Ok(None);
            }
        }
    }

    fn has_untold(&self) -> bool {
        self.has_run || !self.unread.is_empty()
    }

    /// Whatever comes before a request; the turn's end where there is to be none.
    async fn is_held(&mut self, cancel: &Cancel, mind: &Mind) -> Result<Option<TurnEnd>, LogError> {
        if cancel.is_cancelled() || !self.wakes_up(cancel).await? {
            return Ok(Some(TurnEnd::Stopped));
        }
        let is_over = self.has_no_reply_left(mind)?;
        self.catch_up().await?;
        let refused = self.submit().await?.or(is_over);
        Ok(refused.or_else(|| self.cx.gate.take_halt().map(|why| halted(&why))))
    }

    /// Whether the session was given a number of replies and has had them; before the last one it is
    /// told so.
    fn has_no_reply_left(&self, mind: &Mind) -> Result<Option<TurnEnd>, LogError> {
        let Some(most) = self.chosen.turns else {
            return Ok(None);
        };
        if mind.replies >= most {
            let why = format!("It was stopped after {most} replies, all that it was given.");
            return Ok(Some(TurnEnd::Failed(Fault::new(why))));
        }
        if mind.replies > 0 && mind.replies + 1 == most {
            self.tell(
                "turns",
                "This is the last reply that you have: call nothing more, and say what you have done and found and what is left.",
            )?;
        }
        Ok(None)
    }
}
