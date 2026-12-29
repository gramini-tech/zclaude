//! What holds a session still although it has work, and what on its list begins a turn.

use super::Loop;
use super::list::left::stands_still;
use crate::native::cancel::Cancel;
use crate::native::gate::person::notice;
use crate::native::wake;
use crate::session::list::Stage;
use crate::session::log::LogError;

impl Loop {
    /// Something urgent is open elsewhere: stand still until it is done, or until somebody says
    /// something here. What whoever leads had said before is work like the rest and waits too.
    /// `false`: it was stopped.
    pub(super) async fn stand_still(&self, cancel: &Cancel) -> Result<bool, LogError> {
        let mut grew = self.journal.follow();
        loop {
            grew.borrow_and_update();
            if cancel.is_cancelled() {
                return Ok(false);
            }
            let is_spoken_to = self.unread.values().any(|unread| unread.is_persons)
                || self.journal.said_after(self.window.seq());
            if is_spoken_to || !self.journal.list(stands_still) {
                return Ok(true);
            }
            tokio::select! {
                changed = grew.changed() => if changed.is_err() {
                    return Ok(false);
                },
                () = cancel.cancelled() => {}
            }
        }
    }

    /// Nothing is left to do, and the person has not said anything for a while: whoever tells them
    /// somewhere else does. A child's end is told to its lead.
    pub fn waits_for_the_person(&self) {
        let is_at_work = self.cx.jobs.is_busy() || !self.journal.children_at_work().is_empty();
        if self.journal.opened().parent.is_none() && !is_at_work {
            let title = self.journal.now().title;
            notice("idle_prompt", format!("Waiting for you: {title}"), &self.cx);
        }
    }

    /// Between turns: whoever leads has put something on the list, or did not take what was done.
    /// Whether there was anything; it is said, so that a turn begins.
    pub fn hear_of_items(&self) -> Result<bool, LogError> {
        let lines: Vec<String> = self.journal.list(|list| {
            let ended = list.ended();
            let moment = list.at(wake::now_ms());
            let queue = moment.queue().into_iter().filter(|item| {
                item.stage == Stage::New && item.moved > ended && item.news >= item.moved
            });
            queue.map(|item| moment.line(item)).collect()
        });
        if lines.is_empty() || self.journal.opened().parent.is_none() {
            return Ok(false);
        }
        self.says(&format!("On your list:\n{}", lines.join("\n")))?;
        Ok(true)
    }
}
