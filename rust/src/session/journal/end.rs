//! The end of a turn, with what was said and waits for it.

use super::Journal;
use crate::session::event::{Body, TurnEnd};
use crate::session::log::LogError;

impl Journal {
    /// End the turn, unless something was said that it has not read (after event `upto`): then
    /// nothing is written, and the turn goes on. One step, so that no prompt falls in between.
    pub fn end(&self, upto: Option<u64>, how: TurnEnd) -> Result<bool, LogError> {
        self.end_at(None, upto, how)
    }

    /// The same for a turn that was over at `at_ms`.
    pub fn end_at(
        &self,
        at_ms: Option<u64>,
        upto: Option<u64>,
        how: TurnEnd,
    ) -> Result<bool, LogError> {
        let mut inner = self.lock();
        let said = inner.glance.unanswered().to_vec();
        if let Some(upto) = upto
            && inner.glance.said_after(upto)
        {
            return Ok(false);
        }
        if !said.is_empty() {
            let at_ms = at_ms.unwrap_or_else(|| crate::model::time::now_ms().unsigned_abs());
            let event = inner
                .log
                .append_at(at_ms, Body::Ended { said, how }, None)?;
            let event = inner.took(event)?;
            drop(inner);
            self.grew.send_replace(event.seq);
        }
        Ok(true)
    }
}
