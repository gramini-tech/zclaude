//! The end of a child's turn: its work is judged by the command that its brief names.

use std::time::Duration;

use serde_json::json;

use super::Loop;
use crate::native::facts;
use crate::native::team::{Brief, CHECKED};
use crate::native::tools::shell::quietly;
use crate::session::log::LogError;

/// How often a child whose check fails is sent back, and how long the check may take.
const MOST: u32 = 2;
const LIMIT: Duration = Duration::from_mins(15);

/// How the check of a child's brief stands in this turn.
#[derive(Debug)]
pub(super) struct Check {
    failed: u32,
    /// Something was done since it was last run.
    pub is_open: bool,
}

impl Default for Check {
    fn default() -> Self {
        Self {
            failed: 0,
            is_open: true,
        }
    }
}

impl Loop {
    /// Run the check of a child's brief, whatever the child says of its work; whether it is told
    /// that it failed and goes on.
    pub(super) async fn is_not_done(&self, mind: &mut Check) -> Result<bool, LogError> {
        if self.journal.opened().parent.is_none() || !std::mem::take(&mut mind.is_open) {
            return Ok(false);
        }
        let Some(check) = Brief::of(&self.journal.events()?).and_then(|brief| brief.check) else {
            return Ok(false);
        };
        let (command, cx) = (check.clone(), self.cx.clone());
        let ran = tokio::task::spawn_blocking(move || quietly(&command, LIMIT, &cx));
        let (is_ok, output) = ran.await.unwrap_or_else(|error| (false, error.to_string()));
        if self.cx.cancel.is_cancelled() {
            return Ok(false);
        }
        let goes_on = !is_ok && mind.failed < MOST;
        mind.failed += u32::from(!is_ok);
        let text = if goes_on {
            format!(
                "The check of your brief, `{check}`, does not succeed, so you are not done. Find the cause and make it pass without changing what it checks, or say plainly what is in the way."
            )
        } else {
            String::new()
        };
        self.journal.append(facts::tell(
            CHECKED,
            json!({ "ran": check, "ok": is_ok }),
            text,
            goes_on.then_some(output),
        ))?;
        Ok(goes_on)
    }
}
