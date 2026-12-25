//! `cdeck setup wsl`: a Windows machine as one more Linux machine of the deck.
//!
//! Windows has no way to keep a command inside a folder that Git Bash and Node also survive, and
//! no podman without a Linux of its own. In its Linux subsystem both are there, with the
//! machine's own graphics card and, through usbipd, its USB devices. So the sessions of a Windows
//! machine work in there, and what is set up here on the Windows side is little: the
//! distribution made fit, cdeck put into it, and one service that keeps it up ([`hold`]).
//!
//! What only a person can do (install the subsystem, choose a distribution and name an account in
//! it, share a device as administrator) is said with its command, and the next run goes on from there.

mod hold;
mod ini;
mod look;
mod usb;

#[cfg(test)]
mod tests;

use std::path::{Path, PathBuf};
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

use look::{Distribution, Facts, said};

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

/// What is in place at the end.
#[derive(Debug, Default)]
pub(super) struct Ready {
    pub distribution: String,
    pub lines: Vec<(&'static str, String)>,
    pub notes: Vec<String>,
}

/// The Windows side of the machine.
pub(super) struct Windows<'a> {
    pub run: &'a dyn Run,
    /// The person's own folder, where `.wslconfig` is.
    pub folder: &'a Path,
    pub tell: &'a dyn Fn(&str),
}

impl Windows<'_> {
    fn wsl(&self, args: &[&str], input: Option<&str>) -> Ran {
        self.run.run("wsl", args, input)
    }

    /// Run a script in the distribution, as its own user or as root. It goes in as input, so
    /// Windows' quoting has no part in it.
    fn script(&self, distribution: &str, is_root: bool, text: &str) -> Ran {
        let mut args = vec!["-d", distribution];
        if is_root {
            args.extend(["-u", "root"]);
        }
        args.extend(["--exec", "sh", "-s"]);
        self.wsl(&args, Some(text))
    }

    /// Everything from what is there to a distribution in which sessions can work.
    pub fn bring_up(&self, wanted: Option<&str>, may_restart: bool) -> Result<Ready, CliError> {
        let all = self.distributions()?;
        let distribution = choose(&all, wanted)?;
        let name = distribution.as_str();
        // Asked before anything here starts one.
        let running = look::running(&self.wsl(&["--list", "--running", "--quiet"], None), &all);
        let mut notes = Vec::new();
        let gives_memory = self.memory(&mut notes);
        let mut facts = self.facts(name)?;
        if facts.uid == Some(0) {
            return Err(CliError::usage(format!("{name} has no account but root yet."))
                .with_hint(format!("Open it once with `wsl -d {name}`: it asks for a name and a password. Then run this again.")));
        }
        let gives_systemd = !facts.has_systemd && self.systemd(name)?;
        if gives_memory || !facts.has_systemd {
            if !running.is_empty() && !may_restart {
                let what = format!("What runs in {} ends then.", running.join(" and "));
                if !facts.has_systemd {
                    return Err(
                        CliError::usage("WSL has to restart before systemd starts in it.")
                            .with_hint(format!(
                                "{what} `cdeck setup wsl --restart` does it and goes on."
                            )),
                    );
                }
                notes.push(format!(
                    "The new memory limit counts once WSL has restarted. {what} `cdeck setup wsl --restart` does it."
                ));
            } else {
                self.wsl(&["--shutdown"], None);
                facts = self.facts(name)?;
            }
        }
        if !facts.has_systemd {
            let hint = if gives_systemd {
                "/etc/wsl.conf now says systemd=true, and it did not start: does the distribution have systemd?"
            } else {
                "/etc/wsl.conf says systemd=true, and it did not start: does the distribution have systemd?"
            };
            return Err(CliError::usage(format!("{name} runs without systemd.")).with_hint(hint));
        }
        let facts = self.fill(name, facts, &mut notes)?;
        Ok(Ready {
            distribution,
            lines: facts.lines(),
            notes,
        })
    }

    fn distributions(&self) -> Result<Vec<Distribution>, CliError> {
        if !self.wsl(&["--version"], None).ok {
            return Err(CliError::usage("Windows' Linux subsystem is not installed, or too old.")
                .with_hint("In a PowerShell opened as administrator: `wsl --install --no-distribution`, then `wsl --update`. Restart Windows and run this again."));
        }
        Ok(look::distributions(
            &self.wsl(&["--list", "--verbose"], None).stdout,
        ))
    }

    /// Let the subsystem have three quarters of the memory where the person has set no limit:
    /// Windows gives it half, and gets back what it does not use. Whether the file changed.
    fn memory(&self, notes: &mut Vec<String>) -> bool {
        let file = self.folder.join(".wslconfig");
        let has = match std::fs::read_to_string(&file) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(error) => {
                notes.push(format!(
                    "{} could not be read, and is as it was: {error}",
                    file.display()
                ));
                return false;
            }
        };
        let asked = self.run.run(
            "powershell",
            &[
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "(Get-CimInstance Win32_ComputerSystem).TotalPhysicalMemory",
            ],
            None,
        );
        let Ok(total) = asked.stdout.trim().parse::<u64>() else {
            return false;
        };
        let gigabytes = total / 4 * 3 / (1 << 30);
        let Some(text) = ini::or_else(&has, "wsl2", "memory", &format!("{gigabytes}GB")) else {
            return false;
        };
        match store::write_text_atomic(&file, &text, 0o600) {
            Ok(()) => true,
            Err(error) => {
                notes.push(format!("{} could not be written: {error}", file.display()));
                false
            }
        }
    }

    /// Have the distribution start systemd. Whether its file changed.
    fn systemd(&self, name: &str) -> Result<bool, CliError> {
        let at = "/etc/wsl.conf";
        let has = self.wsl(&["-d", name, "--exec", "cat", at], None).stdout;
        let Some(text) = ini::set(&has, "boot", "systemd", "true") else {
            return Ok(false);
        };
        let wrote = self.wsl(
            &["-d", name, "-u", "root", "--exec", "tee", at],
            Some(&text),
        );
        if wrote.ok {
            Ok(true)
        } else {
            Err(failed(
                &format!("{at} in {name} could not be written."),
                &wrote,
            ))
        }
    }

    fn facts(&self, name: &str) -> Result<Facts, CliError> {
        let ran = self.script(name, false, look::LOOK);
        Facts::of(&ran.stdout).ok_or_else(|| failed(&format!("{name} does not answer."), &ran))
    }

    /// Put in what is missing: the programs, cdeck, and leave to run with nobody signed in there.
    fn fill(
        &self,
        name: &str,
        mut facts: Facts,
        notes: &mut Vec<String>,
    ) -> Result<Facts, CliError> {
        let missing = facts.missing();
        if !missing.is_empty() {
            (self.tell)(&format!("Installing {} in {name}...", missing.join(", ")));
            let ran = self.script(name, true, look::PACKAGES);
            if !ran.ok {
                return Err(failed(
                    &format!("{} could not be installed in {name}.", missing.join(", ")),
                    &ran,
                ));
            }
        }
        if !facts.lingers {
            let ran = self.wsl(
                &[
                    "-d",
                    name,
                    "-u",
                    "root",
                    "--exec",
                    "loginctl",
                    "enable-linger",
                    &facts.user,
                ],
                None,
            );
            if !ran.ok {
                return Err(failed(
                    "Services could not be let run without a sign-in.",
                    &ran,
                ));
            }
        }
        if !facts.has_bus() {
            let ran = self.script(name, false, look::BUS);
            if !ran.ok {
                notes.push(format!(
                    "A box in {name} is not held to its limits: your session bus there does not start ({}).",
                    look::said(&ran)
                ));
            }
        }
        if facts.cdeck.is_none() {
            (self.tell)(&format!("Installing cdeck in {name}..."));
            let ran = self.script(name, false, &look::installer());
            if !ran.ok {
                return Err(failed(
                    &format!("cdeck could not be installed in {name}."),
                    &ran,
                ));
            }
        }
        if !missing.is_empty() || facts.cdeck.is_none() {
            facts = self.facts(name)?;
        }
        Ok(facts)
    }
}

/// The distribution to work in: the named one, else Windows' default, else the first.
fn choose(all: &[Distribution], wanted: Option<&str>) -> Result<String, CliError> {
    const INSTALL: &str = "`wsl --install -d Debian` installs one and asks for a name and a password in it. Then run this again.";
    let for_people = || all.iter().filter(|d| d.is_for_people());
    let found = if let Some(name) = wanted {
        for_people().find(|d| d.name.eq_ignore_ascii_case(name))
    } else {
        for_people()
            .find(|d| d.is_default)
            .or_else(|| for_people().next())
    };
    let Some(found) = found else {
        let names: Vec<&str> = for_people().map(|d| d.name.as_str()).collect();
        let (what, next) = match wanted {
            Some(name) if !names.is_empty() => (
                format!("There is no distribution {name} here."),
                format!("One of: {}.", names.join(", ")),
            ),
            _ => (
                "There is no Linux distribution on this machine yet.".to_owned(),
                INSTALL.to_owned(),
            ),
        };
        return Err(CliError::usage(what).with_hint(next));
    };
    if found.version == 2 {
        return Ok(found.name.clone());
    }
    Err(CliError::usage(format!(
        "{} runs on WSL 1, which has no Linux kernel.",
        found.name
    ))
    .with_hint(format!(
        "`wsl --set-version {} 2` converts it; back up large projects first.",
        found.name
    )))
}

fn failed(what: &str, ran: &Ran) -> CliError {
    CliError::usage(what).with_hint(said(ran))
}
