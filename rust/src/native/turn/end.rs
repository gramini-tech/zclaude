//! A turn's end, written into the log.

use std::sync::Arc;

use super::Loop;
use crate::model::pool::blocking;
use crate::session::event::TurnEnd;
use crate::session::log::LogError;

impl Loop {
    /// Write the turn's end; a prompt that a hook refused leaves the conversation with it.
    pub(super) async fn closes(&mut self, how: TurnEnd) -> Result<bool, LogError> {
        let seq = self.window.seq();
        let Some(to) = self.refused.take() else {
            // A turn that is done answers first what was said in the meantime. The window may have
            // it already: only a request takes it to the model.
            let is_done = how == TurnEnd::Done;
            if is_done && !self.unread.is_empty() {
                return Ok(false);
            }
            let upto = is_done.then_some(seq);
            return self.journal.end(upto, how);
        };
        let journal = Arc::clone(&self.journal);
        // What was open before it is read from the log again.
        blocking(move || journal.refuse(to, seq, how)).await?;
        Ok(true)
    }
}
