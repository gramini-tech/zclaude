//! The first program in a terminal on Windows, which is the shell itself: there is no `sudo` to unlock.

use std::ffi::OsString;
use std::io::Result;

use portable_pty::{CommandBuilder, PtySize};

use super::{Lock, Start};
use crate::native::keep::pty::{Opened, open};

pub(super) struct Lead {
    /// What it answers.
    lock: Lock,
}

impl Lead {
    pub(super) async fn unlocks(&mut self, _: Option<String>) -> Result<Lock> {
        std::future::ready(Ok(self.lock.clone())).await
    }
}

/// Open a terminal and start in it what `start` says. `first` is for the other systems.
pub(super) async fn begun(
    start: Start,
    _first: Vec<OsString>,
    size: PtySize,
    dress: impl FnOnce(CommandBuilder) -> CommandBuilder,
) -> Result<(Opened, Lead, Lock)> {
    let argv = start.argv.into_iter().map(OsString::from).collect();
    let opened = open(dress(CommandBuilder::from_argv(argv)), size)?;
    let lock = Lock::Refused("Windows has no such thing.".to_owned());
    std::future::ready(Ok((opened, Lead { lock }, Lock::Open))).await
}
