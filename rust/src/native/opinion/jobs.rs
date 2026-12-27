//! Commands that run beside the session, as its log tells of them.

use super::{Step, Work};
use crate::native::facts;
use crate::session::block::{Block, say_all};
use crate::session::event::Body;

/// How a command stands that runs beside the session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Job {
    Runs,
    /// With what was said of its end.
    Ended(String),
}

impl<'a> Work<'a> {
    /// The command that a call left running beside the session, as it stands now; `None` for a call
    /// that left none.
    #[must_use]
    pub fn job(&self, step: &Step<'_>) -> Option<Job> {
        let of = step.shown.iter().find_map(|block| match block {
            Block::Output {
                pile, exit: None, ..
            } => Some(pile),
            _ => None,
        })?;
        let is_end = |block: &Block| matches!(block, Block::Output { pile, exit: Some(_), .. } if pile == of);
        let ended = self.events.iter().find_map(|e| match &e.body {
            Body::Told { key, text, .. } if *key == facts::job(of) => Some(text.clone()),
            Body::Ran { shown, .. } if shown.iter().any(is_end) => Some(say_all(shown)),
            _ => None,
        });
        Some(ended.map_or(Job::Runs, Job::Ended))
    }

    /// The command of a call that started one which has not ended.
    #[must_use]
    pub fn still_runs(&self, step: &Step<'a>) -> Option<&'a str> {
        step.command().filter(|_| self.job(step) == Some(Job::Runs))
    }
}
