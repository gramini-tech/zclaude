//! `cdeck setup wsl`: a Windows machine as one more Linux machine of the deck.
//!
//! Windows has no way to keep a command inside a folder that Git Bash and Node also survive, and
//! no podman without a Linux of its own. In its Linux subsystem both are there, with the
//! machine's own graphics card and, through usbipd, its USB devices. So the sessions of a Windows
//! machine work in there, and what is set up here on the Windows side is little: the
//! distribution made fit, cdeck put into it, and one service that keeps it up ([`hold`]).
//!
//! What only a person can do (install the subsystem, share a device as administrator) is said with
//! its command, and the next run goes on from there.

mod hold;
mod host;
mod ini;
mod inside;
mod look;
mod usb;
mod windows;

#[cfg(test)]
mod tests;

use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::model::cli::{self, CliError, Outcome, Parsed};
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::model::store;
use crate::service::defs;
use crate::service::manager::{Ran, Run, SystemRun};
use crate::service::system::{self, Parts};

use look::said;
use windows::{Ready, Windows};

/// What the service keeps up; its one writer is this command.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Kept {
    pub distribution: String,
    /// The USB ports whose devices are the distribution's, such as `4-4`.
    #[serde(default)]
    pub usb: Vec<String>,
}

impl Kept {
    fn file(home: &Home) -> PathBuf {
        home.root().join("wsl.json")
    }

    pub fn read(home: &Home) -> Option<Self> {
        serde_json::from_str(&std::fs::read_to_string(Self::file(home)).ok()?).ok()
    }

    fn write(&self, home: &Home) -> Result<(), CliError> {
        let value = serde_json::to_value(self).map_err(|e| CliError::internal(e.to_string()))?;
        store::write_json_atomic(&Self::file(home), &value, 0o600)
            .map_err(|e| CliError::internal(format!("wsl.json could not be written: {e}")))
    }
}

/// Runs `wsl` and its like: they speak UTF-8 when asked to, and installing takes minutes.
struct Patient;

impl Run for Patient {
    fn run(&self, program: &str, args: &[&str], input: Option<&str>) -> Ran {
        const LIMIT: Duration = Duration::from_mins(15);
        let mut command = Command::new(program);
        command.args(args).env("WSL_UTF8", "1");
        match crate::model::proc::run(&mut command, input, LIMIT) {
            Ok(ran) if !ran.timed_out => Ran {
                ok: ran.ok,
                code: ran.code,
                stdout: ran.stdout,
                stderr: ran.stderr,
            },
            Ok(_) => Ran {
                stderr: format!("{program} did not answer"),
                ..Ran::default()
            },
            Err(error) => Ran {
                stderr: format!("{program} could not be started: {error}"),
                ..Ran::default()
            },
        }
    }
}

/// `setup wsl [<distribution>] [--restart | --remove]`, `setup wsl usb [<port>] [--remove]`.
pub(super) fn run(home: &Home, env: &Env, parsed: &Parsed) -> Outcome {
    if !cfg!(windows) {
        return Err(CliError::usage(
            "`cdeck setup wsl` is for Windows, whose sessions work in its Linux subsystem.",
        )
        .with_hint("Here cdeck works as it is. `cdeck setup` shows what is in place."));
    }
    match parsed.arg(1) {
        Some("hold") => hold::run(home),
        Some("usb") => {
            let port = parsed.arg(2);
            usb::command(home, &Patient, port, parsed.flag("remove"), &|| {
                service(home, env)
            })
        }
        _ if parsed.flag("remove") => {
            remove(home, env);
            Ok(cli::exit::OK)
        }
        wanted => {
            // Said before minutes go into the distribution.
            if let Some(why) = system::missing(home, env) {
                return Err(CliError::usage("cdeck itself is not installed yet.").with_hint(why));
            }
            let folder = env
                .get("USERPROFILE")
                .map(PathBuf::from)
                .ok_or_else(|| CliError::internal("USERPROFILE is not set"))?;
            let side = Windows {
                run: &Patient,
                folder: &folder,
                tell: &cli::info,
            };
            let ready = side.bring_up(wanted, parsed.flag("restart"))?;
            let usb = Kept::read(home).map(|kept| kept.usb).unwrap_or_default();
            Kept {
                distribution: ready.distribution.clone(),
                usb,
            }
            .write(home)?;
            service(home, env)?;
            report(&ready);
            Ok(cli::exit::OK)
        }
    }
}

/// Install the service that keeps it up, or have it read what it keeps up again.
fn service(home: &Home, env: &Env) -> Result<(), CliError> {
    let done = system::install(home, env, &defs::WSL);
    if !done.installed {
        return Err(
            CliError::usage("The service that keeps the distribution up did not start.")
                .with_hint(done.detail.unwrap_or_default()),
        );
    }
    if done.unchanged {
        Parts::new(home, env)
            .manager(&SystemRun)
            .restart(&defs::WSL);
    }
    Ok(())
}

fn remove(home: &Home, env: &Env) {
    let was = Parts::new(home, env)
        .manager(&SystemRun)
        .uninstall(&defs::WSL);
    let _ = std::fs::remove_file(Kept::file(home));
    if was {
        cli::success("Windows no longer keeps the distribution up.");
        cli::info(
            "The distribution and the cdeck in it are as they were; it sleeps when nobody uses it.",
        );
    } else {
        cli::info("Nothing was set up.");
    }
}

fn report(ready: &Ready) {
    let name = &ready.distribution;
    cli::success(&format!(
        "This machine works in {name}, from your sign-in to Windows on."
    ));
    for (label, text) in &ready.lines {
        cli::out(&format!("  {label:<9}{text}"));
    }
    for note in &ready.notes {
        cli::warn(note);
    }
    cli::info(&format!(
        "Go on in there: `wsl -d {name}`, then `cdeck sync login` to put it on your deck. Keep projects in its home folder; under /mnt/c files are slow."
    ));
    cli::info("USB devices: `cdeck setup wsl usb`.");
}

fn failed(what: &str, ran: &Ran) -> CliError {
    CliError::usage(what).with_hint(said(ran))
}
