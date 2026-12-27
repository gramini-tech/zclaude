//! The Windows side of the machine: which distribution, what it may take of the machine, and the
//! restart after which that counts.

use std::path::Path;

use super::failed;
use super::host::Host;
use super::ini;
use super::inside::Inside;
use super::look::{self, Distribution, Facts};
use crate::model::cli::CliError;
use crate::model::store;
use crate::service::manager::{Ran, Run};

/// What is in place at the end.
#[derive(Debug, Default)]
pub struct Ready {
    pub distribution: String,
    pub lines: Vec<(&'static str, String)>,
    pub notes: Vec<String>,
}

pub struct Windows<'a> {
    pub run: &'a dyn Run,
    /// The person's own folder, where `.wslconfig` is.
    pub folder: &'a Path,
    pub tell: &'a dyn Fn(&str),
}

impl Windows<'_> {
    pub fn wsl(&self, args: &[&str], input: Option<&str>) -> Ran {
        self.run.run("wsl", args, input)
    }

    pub fn inside<'a>(&'a self, name: &'a str) -> Inside<'a> {
        Inside { side: self, name }
    }

    /// Everything from what is there to a distribution in which sessions can work.
    pub fn bring_up(&self, wanted: Option<&str>, may_restart: bool) -> Result<Ready, CliError> {
        let all = self.distributions(wanted)?;
        let distribution = choose(&all, wanted)?;
        // Asked before anything here starts one.
        let running = look::running(&self.wsl(&["--list", "--running", "--quiet"], None), &all);
        let ends = what_ends(&running, may_restart);
        let host = Host::ask(self.run, &distribution);
        let inside = self.inside(&distribution);
        let mut notes = Vec::new();
        let facts = self.settled(&inside, &host, ends, &mut notes)?;
        fit(&distribution, &facts)?;
        notes.extend(host.growth(facts.disk).told(&distribution));
        let facts = inside.fill(facts, &mut notes)?;
        Ok(Ready {
            lines: facts.lines(),
            distribution,
            notes,
        })
    }

    /// The distribution after what only a restart of WSL changes.
    fn settled(
        &self,
        inside: &Inside<'_>,
        host: &Host,
        ends: Option<String>,
        notes: &mut Vec<String>,
    ) -> Result<Facts, CliError> {
        let facts = inside.facts()?;
        may_go_on(inside.name, &facts, ends.as_deref())?;
        let is_changed = self.limits(host, notes);
        inside.prepare(&facts)?;
        match restart(&facts, is_changed, ends) {
            Restart::None => Ok(facts),
            Restart::Later(note) => {
                notes.push(note);
                Ok(facts)
            }
            Restart::Now => {
                self.wsl(&["--shutdown"], None);
                inside.shrink(host, &facts, notes);
                inside.facts()
            }
        }
    }

    /// Those that are here; where a person has none yet, the wanted one or Debian is installed.
    fn distributions(&self, wanted: Option<&str>) -> Result<Vec<Distribution>, CliError> {
        if !self.wsl(&["--version"], None).ok {
            return Err(CliError::usage("Windows' Linux subsystem is not installed, or too old.")
                .with_hint("In a PowerShell opened as administrator: `wsl --install --no-distribution`, then `wsl --update`. Restart Windows and run this again."));
        }
        let all = self.listed();
        if all.iter().any(Distribution::is_for_people) {
            return Ok(all);
        }
        let name = wanted.unwrap_or("Debian");
        (self.tell)(&format!("Installing {name}..."));
        let ran = self.wsl(&["--install", "-d", name, "--no-launch"], None);
        if !ran.ok {
            return Err(failed(&format!("{name} could not be installed."), &ran));
        }
        Ok(self.listed())
    }

    fn listed(&self) -> Vec<Distribution> {
        look::distributions(&self.wsl(&["--list", "--verbose"], None).stdout)
    }

    /// Give the subsystem what Windows can spare, each where the person has set no limit.
    /// Whether the file changed.
    fn limits(&self, host: &Host, notes: &mut Vec<String>) -> bool {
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
        let text = host
            .limits()
            .iter()
            .fold(has.clone(), |text, (key, value)| {
                ini::or_else(&text, "wsl2", key, value).unwrap_or(text)
            });
        if text == has {
            return false;
        }
        match store::write_text_atomic(&file, &text, 0o600) {
            Ok(()) => true,
            Err(error) => {
                notes.push(format!("{} could not be written: {error}", file.display()));
                false
            }
        }
    }
}

/// What a restart of WSL would end, where the person has not said that it may.
fn what_ends(running: &[String], may_restart: bool) -> Option<String> {
    (!running.is_empty() && !may_restart).then(|| {
        format!(
            "What runs in {} ends then. `cdeck setup wsl --restart` does it",
            running.join(" and ")
        )
    })
}

enum Restart {
    None,
    /// What the person hears instead.
    Later(String),
    Now,
}

fn restart(facts: &Facts, is_changed: bool, ends: Option<String>) -> Restart {
    match ends {
        _ if facts.is_ready() && !is_changed => Restart::None,
        Some(ends) => Restart::Later(format!(
            "The new limits count once WSL has restarted. {ends}."
        )),
        None => Restart::Now,
    }
}

/// Nothing is written where the work would stop halfway.
fn may_go_on(name: &str, facts: &Facts, ends: Option<&str>) -> Result<(), CliError> {
    match ends {
        Some(ends) if !facts.is_ready() => Err(CliError::usage(format!(
            "WSL has to restart before {name} can be set up."
        ))
        .with_hint(format!("{ends} and goes on."))),
        _ => Ok(()),
    }
}

/// Whether sessions can work in it, after what a restart changes.
fn fit(name: &str, facts: &Facts) -> Result<(), CliError> {
    let (what, why) = if facts.is_new() {
        (
            "still opens as root",
            "/etc/wsl.conf in it names your account under [user], and WSL does not follow it: is WSL up to date? `wsl --update`",
        )
    } else if !facts.has_systemd {
        (
            "runs without systemd",
            "/etc/wsl.conf says systemd=true, and it did not start: does the distribution have systemd?",
        )
    } else {
        return Ok(());
    };
    Err(CliError::usage(format!("{name} {what}.")).with_hint(why))
}

/// The distribution to work in: the named one, else Windows' default, else the first.
fn choose(all: &[Distribution], wanted: Option<&str>) -> Result<String, CliError> {
    const INSTALL: &str =
        "`wsl --install -d Debian --no-launch` installs one. Then run this again.";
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
