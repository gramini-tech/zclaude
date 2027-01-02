//! The programs that this one is as well: the small ones that are started many times, and those that
//! the daemon starts for its sessions and terminals.

use std::process::ExitCode;
use std::sync::Arc;

use anyhow::{Context as _, Result};

use crate::clock::{self, Keeper};
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::router::harness::Host;
use crate::router::server::Router;
use crate::router::sessions::{self, Sessions};
use crate::terminal::kept::{self, Terminals};

/// Be the small program that `argv` names, before any setting is read. `None`: it names none.
#[must_use]
pub fn run(argv: &[String]) -> Option<ExitCode> {
    let (verb, rest) = argv.split_first()?;
    // As the system gave them: a path need not be text.
    let given = || std::env::args_os().skip(2).collect::<Vec<_>>();
    let code = match verb.as_str() {
        "host" => crate::host::main(rest),
        // What Claude Code runs at each event of a session that is on the deck.
        "hook" => crate::harness::seat::hook(),
        "keep" => crate::native::keep::main(&given()),
        "fence" => crate::native::fence::main(&given()),
        #[cfg(unix)]
        crate::session::container::roots::VERB => crate::session::container::roots::main(&given()),
        #[cfg(unix)]
        crate::terminal::within::VERB => crate::terminal::within::main(rest),
        _ => return None,
    };
    Some(code)
}

/// Give the daemon at `port` its sessions and terminals. Their programs are this one too, and dial it.
pub fn start_with(home: &Home, router: &mut Router, port: u16) -> Result<()> {
    let program = std::env::current_exe().context("could not find this program")?;
    let daemon = format!("http://127.0.0.1:{port}");
    let feed = Arc::clone(&router.control);
    let sessions = Arc::new(Sessions::new(
        home.clone(),
        Env::process(),
        router.token.clone(),
        sessions::spawn_worker(daemon.clone(), program.clone()),
        Box::new(move |event| feed.events.emit(event)),
    ));
    router.harness = Some(Arc::new(Host::new(
        home.clone(),
        std::env::current_dir().unwrap_or_default(),
        Arc::clone(&sessions),
    )));
    router.sessions = Some(Arc::clone(&sessions));
    let feed = Arc::clone(&router.control);
    router.terminals = Some(Terminals::new(
        router.token.clone(),
        kept::spawn_holder(daemon.clone(), program.clone()),
        Box::new(move |event| feed.events.emit(event)),
        sessions.told_by_terminals(),
    ));
    clock::begin(home, &Env::process(), Keeper::Daemon);
    let home = home.clone();
    tokio::spawn(crate::house::start::keep(home, daemon, program, sessions));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_of_a_person_is_none_of_the_small_programs() {
        for argv in [
            &[][..],
            &["status"],
            &["terminal-holder"],
            &["router", "serve"],
        ] {
            let argv: Vec<_> = argv.iter().map(|&word| word.to_owned()).collect();
            assert!(run(&argv).is_none(), "{argv:?}");
        }
    }
}
