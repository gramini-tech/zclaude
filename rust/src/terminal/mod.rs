//! Terminals of this machine for the person, wherever they are: a shell of their own, or a command
//! that only they may run.
//!
//! | | |
//! |---|---|
//! | [`holder`] | `cdeck terminal-holder`, a program for each terminal, which outlives the daemon |
//! | [`here`] | the same, held by the window that the person sits at |
//! | [`within`] | `cdeck terminal-run`, the first program in a terminal: it unlocks `sudo` there |
//! | [`kept`] | the daemon's side: which terminals there are, and the line between each and who looks |
//! | [`given`] | what one is opened for, and what is started in it |
//! | `opening` | a new one |
//! | `elevated` | administrator rights on Windows |
//! | `front` | the programs in a terminal by name, and the end of all of them |
//! | `drawing` | what was drawn, and what a page that lacks some of it gets |
//! | `held` | the program in the terminal, what it drew and what was typed |
//! | `page` | one page that looks: what it types, what it is shown, and how fast |
//! | [`told`] | what the session hears that asked for a command |
//! | `lines`, `waiting` | in the daemon: the line of each holder, and who waits for one |
//!
//! The daemon passes on what is typed and drawn and keeps none of it.

mod drawing;
#[cfg(any(windows, test))]
#[cfg_attr(not(windows), allow(dead_code))]
mod elevated;
mod front;
pub mod given;
mod held;
pub mod here;
pub mod holder;
pub mod kept;
mod lines;
mod opening;
mod page;
#[cfg(test)]
#[cfg(unix)]
pub(crate) mod testkit;
pub mod told;
mod waiting;
#[cfg(unix)]
pub mod within;
#[cfg(windows)]
#[path = "within_windows.rs"]
pub mod within;

use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, PoisonError};

use serde::{Deserialize, Serialize};

/// The ticket of the holder of terminal `id`, made from the router's own token `key`: good for that
/// terminal and for nothing else.
#[must_use]
pub fn ticket(key: &str, id: &str) -> String {
    let name = [b"cdeck terminal ", id.as_bytes()].concat();
    let mac = crate::model::cipher::mac(key.as_bytes(), &name);
    format!("cdt_{id}.{}", crate::model::paths::hex(&mac))
}

/// The first program in a terminal: this one again.
pub fn first() -> std::io::Result<Vec<OsString>> {
    Ok(vec![std::env::current_exe()?.into(), within::VERB.into()])
}

/// What the first program in a terminal is to start.
#[derive(Serialize, Deserialize)]
struct Start {
    argv: Vec<String>,
    folder: PathBuf,
    /// Not before `sudo` is unlocked; on Windows, as an administrator.
    waits: bool,
}

impl Start {
    fn begins(&self) -> std::io::Result<tokio::process::Child> {
        let Some((program, args)) = self.argv.split_first() else {
            return Err(std::io::Error::other("no program"));
        };
        let args: Vec<OsString> = args.iter().map(OsString::from).collect();
        let mut command = crate::native::shell_env::command(program.as_ref(), &args);
        command.current_dir(&self.folder);
        tokio::process::Command::from(command).spawn()
    }
}

/// How `sudo` is in a terminal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Lock {
    Open,
    /// It wants a password.
    Shut,
    Refused(String),
}

fn locked<T>(what: &Mutex<T>) -> MutexGuard<'_, T> {
    what.lock().unwrap_or_else(PoisonError::into_inner)
}
