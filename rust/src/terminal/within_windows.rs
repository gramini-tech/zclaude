//! The first program in a terminal on Windows: the shell itself, or `cdeck terminal-run`, which goes
//! for administrator rights ([`super::elevated`]). The password is asked for in the terminal, which no
//! other program can open there.

use std::ffi::OsString;
use std::io::Result;
use std::process::ExitCode;

use portable_pty::{CommandBuilder, PtySize};

use super::{Lock, Start, elevated};
use crate::model::pool::blocking;
use crate::native::keep::pty::{Opened, open};

pub const VERB: &str = "terminal-run";

const IN_THERE: &str =
    "Windows asks for the password in the terminal. Open a new one as administrator.";

/// Nothing is unlocked from outside: it only says why.
pub(super) struct Lead(&'static str);

impl Lead {
    pub(super) async fn unlocks(&mut self, _: Option<String>) -> Result<Lock> {
        std::future::ready(Ok(Lock::Refused(self.0.to_owned()))).await
    }
}

/// Open a terminal and start in it what `start` says, by way of `first` where it wants the rights.
pub(super) async fn begun(
    start: Start,
    mut first: Vec<OsString>,
    size: PtySize,
    dress: impl FnOnce(CommandBuilder) -> CommandBuilder,
) -> Result<(Opened, Lead, Lock)> {
    let argv = if start.waits {
        let told = blocking(move || elevated::sealed(&start)).await?;
        first.extend(told.into_iter().map(OsString::from));
        first
    } else {
        start.argv.into_iter().map(OsString::from).collect()
    };
    let opened = open(dress(CommandBuilder::from_argv(argv)), size)?;
    Ok((opened, Lead(IN_THERE), Lock::Open))
}

pub fn main(args: &[String]) -> ExitCode {
    elevated::main(args)
}
