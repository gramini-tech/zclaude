//! Beside a session's log: how far what it says has been posted in the inbox. A daemon that starts
//! again goes on from there, so nothing is left out and nothing is said twice.

use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::log::LOG;
use crate::model::store::write_json_atomic;

const POSTED: &str = "posted.json";

/// A place in a log: how many events, and how many bytes they take.
pub type At = (u64, u64);

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Posted {
    pub upto: At,
    /// Where the turn began that was running there: it is read again from its beginning.
    pub turn: At,
}

impl Posted {
    /// That of the session in `dir`. One that cannot be read says that nothing was posted, which
    /// costs a second reading and no second post.
    #[must_use]
    pub fn of(dir: &Path) -> Self {
        let read = std::fs::read(dir.join(POSTED)).ok();
        let read = read.and_then(|bytes| serde_json::from_slice(&bytes).ok());
        read.unwrap_or_default()
    }

    /// # Errors
    ///
    /// The disk did not take it.
    pub fn keep(&self, dir: &Path) -> io::Result<()> {
        write_json_atomic(&dir.join(POSTED), self, 0o600)
    }

    /// Everything that is in the log of `dir` now, `seq` events, is another session's to say.
    ///
    /// # Errors
    ///
    /// The disk did not take it.
    pub fn pass_over(dir: &Path, seq: u64) -> io::Result<()> {
        let at = (seq, std::fs::metadata(dir.join(LOG))?.len());
        Self { upto: at, turn: at }.keep(dir)
    }
}
