//! Where the screen goes: how a session is named or picked, and reached on its machine.

use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::time::Instant;

use serde::Deserialize;

use super::driving::{MENU_OFF, MENU_SCREEN, PASTE_OFF, PASTE_ON};
use super::{Dial, Screen, is_terminal};
use crate::deck::resume::{Listed, Way};
use crate::model::api::Client;
use crate::model::cli::{self, CliError, Outcome, exit};
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::model::time::now_ms;
use crate::model::view::Marks;
use crate::session::event::Opened;
use crate::ui::prompt::{Io, Terminal};

/// A session that was reached.
pub(super) struct There {
    pub way: Way,
    pub dial: Dial,
    opened: Opened,
    is_live: bool,
}

/// `GET sessions/{id}`, as much of it as is read here.
#[derive(Deserialize)]
struct Shown {
    opened: Opened,
    live: bool,
}

impl There {
    /// One that is not there is said at once, not on a screen.
    pub(super) fn reach(home: &Home, way: Way) -> Result<Self, CliError> {
        let (home, machine) = (home.clone(), way.machine.clone());
        let dial: Dial = Arc::new(move || {
            let client = Client::connect(&home)?;
            Ok(match &machine {
                Some(machine) => client.on(machine),
                None => client,
            })
        });
        let shown = dial()?.get(&format!("sessions/{}", way.id))?;
        let shown = Shown::deserialize(shown);
        let Shown { opened, live } = shown.map_err(|e| CliError::internal(e.to_string()))?;
        Ok(Self {
            way,
            dial,
            opened,
            is_live: live,
        })
    }

    /// Where it works, on its machine.
    pub(super) fn folder(&self) -> &Path {
        &self.opened.cwd
    }

    /// The words that start its own program on it again, when that draws its own screen and nobody
    /// sits at it.
    pub(super) fn window(&self) -> Option<Vec<String>> {
        let harness = crate::harness::find(&self.opened.harness);
        let closed = harness.filter(|_| !self.is_live)?;
        closed.goes_on_there(&self.opened)
    }

    /// Go on in the session's own program: on this machine it is started, for another one its
    /// command is printed, because it draws its own screen and has to run there.
    pub(super) fn goes_on_in_its_own(&self, words: &[String]) -> Outcome {
        let folder = &self.opened.cwd;
        let Some(machine) = &self.way.machine else {
            return started(folder, words);
        };
        let (folder, words) = (folder.display(), words.join(" "));
        cli::info(&format!(
            "Its window is closed. It goes on in a terminal on {machine}, with these two lines; \
             `--plain` shows it here."
        ));
        cli::out(&format!("cd \"{folder}\"\ncdeck {words}"));
        Ok(exit::OK)
    }
}

fn started(folder: &Path, words: &[String]) -> Outcome {
    let mut command = Command::new(std::env::current_exe()?);
    let status = command.args(words).current_dir(folder).status();
    let status = status.map_err(|error| {
        let folder = folder.display();
        CliError::usage(format!("It cannot go on in {folder}: {error}"))
    })?;
    Ok(status.code().unwrap_or(exit::INTERRUPTED))
}

/// The session that `word` means, or without one the one that the person picks.
pub(super) fn asked_for(
    home: &Home,
    word: Option<&str>,
    env: &Env,
) -> Result<Option<Way>, CliError> {
    let listed = Listed::read(&Client::connect(home)?, &std::env::current_dir()?, None)?;
    word.map_or_else(
        || chosen(&listed, env),
        |word| named(home, &listed, word).map(Some),
    )
}

fn named(home: &Home, listed: &Listed, word: &str) -> Result<Way, CliError> {
    let found = listed.named(word)?;
    found.map_or_else(|| by_its_id(Client::connect(home)?, word), Ok)
}

/// The session whose id begins so, also one that is on no list: a child, or one that went on as
/// another.
fn by_its_id(client: Client, word: &str) -> Result<Way, CliError> {
    let machine = word.split_once('/').map(|(machine, _)| machine.trim());
    let (_, id) = crate::ops::session_at(client, word)?;
    Ok(Way {
        machine: machine.map(str::to_owned),
        id,
    })
}

/// The session that the person picks. Where nothing can be picked, the list is printed.
fn chosen(listed: &Listed, env: &Env) -> Result<Option<Way>, CliError> {
    if listed.is_empty() {
        return Err(CliError::usage("No machine has a session yet.")
            .with_hint("`cdeck <account> --on native` starts one."));
    }
    let marks = Marks::for_stdout();
    if is_terminal() {
        return Ok(Terminal::detect(env).with_io(|io| listed.picked(io, &marks)));
    }
    cli::out(&printed(listed, &marks));
    Err(CliError::usage("Which session? cdeck resume <name>"))
}

fn printed(listed: &Listed, marks: &Marks) -> String {
    let rows = listed.rows(marks, now_ms());
    let rows: Vec<String> = rows.into_iter().map(|row| row.text).collect();
    rows.join("\n")
}

/// Pick on a screen of its own, over the session that is open.
fn picked_over(listed: &Listed, io: &mut Io<'_>) -> std::io::Result<Option<Way>> {
    write!(io.out, "{PASTE_OFF}{MENU_SCREEN}\u{1b}[H")?;
    let way = listed.picked(io, &Marks::for_stdout());
    write!(io.out, "{MENU_OFF}{PASTE_ON}")?;
    Ok(way)
}

impl Screen {
    /// Go to the session that was asked for, if one was: whether this screen is over. Without `io`
    /// nothing can be picked, and the list is printed.
    pub(super) fn goes(&mut self, io: Option<&mut Io<'_>>) -> std::io::Result<bool> {
        let Some(word) = self.wanted.take() else {
            return Ok(false);
        };
        let found = match self.others() {
            Ok(others) if word.is_empty() => Ok(self.picked(&others, io)?),
            others => others.and_then(|others| named(&self.home, &others, &word).map(Some)),
        };
        let reached =
            found.and_then(|way| way.map(|way| There::reach(&self.home, way)).transpose());
        match reached {
            Ok(next) => self.next = next,
            Err(error) => self.deck.say_notice(error.message, Instant::now()),
        }
        Ok(self.next.is_some())
    }

    fn others(&self) -> Result<Listed, CliError> {
        let client = Client::connect(&self.home)?;
        let is_here = self.there.way.machine.is_none();
        let near = if is_here {
            &*self.there.opened.cwd
        } else {
            Path::new("")
        };
        let others = Listed::read(&client, near, Some(self.deck.id()))?;
        if others.is_empty() {
            return Err(CliError::usage("There is no other session."));
        }
        Ok(others)
    }

    fn picked(&mut self, others: &Listed, io: Option<&mut Io<'_>>) -> std::io::Result<Option<Way>> {
        if let Some(io) = io {
            return picked_over(others, io);
        }
        let rows = printed(others, &Marks::for_stdout());
        self.deck.printed.extend(rows.lines().map(str::to_owned));
        self.deck
            .printed
            .push("Which one? /resume <name>".to_owned());
        Ok(None)
    }
}
