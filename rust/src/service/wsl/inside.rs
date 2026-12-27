//! What is done in the distribution, from Windows.

use super::failed;
use super::host::{self, Growth, Host};
use super::ini;
use super::look::{self, Facts, said};
use super::windows::Windows;
use crate::model::cli::CliError;
use crate::service::manager::Ran;

/// What helps where the installer ran and left no cdeck: it takes the published release.
const NOT_PUT: &str = "Is this version published? Else copy its Linux binary to ~/.cdeck/bin/cdeck in there, make it executable and run this again.";

pub struct Inside<'a> {
    pub side: &'a Windows<'a>,
    pub name: &'a str,
}

impl Inside<'_> {
    /// Run a script in the distribution, as its own user or as root. It goes in as input, so
    /// Windows' quoting has no part in it.
    pub fn script(&self, is_root: bool, text: &str) -> Ran {
        let mut args = vec!["-d", self.name];
        if is_root {
            args.extend(["-u", "root"]);
        }
        args.extend(["--exec", "sh", "-s"]);
        self.side.wsl(&args, Some(text))
    }

    pub fn facts(&self) -> Result<Facts, CliError> {
        let ran = self.script(false, look::LOOK);
        Facts::of(&ran.stdout)
            .ok_or_else(|| failed(&format!("{} does not answer.", self.name), &ran))
    }

    /// What counts from the next start on: systemd, and an account where only root has one.
    pub fn prepare(&self, facts: &Facts) -> Result<(), CliError> {
        if facts.is_ready() {
            return Ok(());
        }
        let (name, at) = (self.name, "/etc/wsl.conf");
        let has = self
            .side
            .wsl(&["-d", name, "--exec", "cat", at], None)
            .stdout;
        let mut text = has.clone();
        text = ini::set(&text, "boot", "systemd", "true").unwrap_or(text);
        if facts.is_new() {
            let account = self.account()?;
            text = ini::set(&text, "user", "default", &account).unwrap_or(text);
        }
        if text == has {
            return Ok(());
        }
        let wrote = self.side.wsl(
            &["-d", name, "-u", "root", "--exec", "tee", at],
            Some(&text),
        );
        if wrote.ok {
            Ok(())
        } else {
            Err(failed(
                &format!("{at} in {name} could not be written."),
                &wrote,
            ))
        }
    }

    fn account(&self) -> Result<String, CliError> {
        let name = self.name;
        let ran = self.script(true, &look::account(&host::account(self.side.folder)));
        let made = ran.stdout.lines().find_map(|l| l.strip_prefix("account="));
        let Some(account) = made.filter(|_| ran.ok) else {
            return Err(failed(
                &format!("No account could be made in {name}."),
                &ran,
            ));
        };
        (self.side.tell)(&format!(
            "Your account in {name} is {account}, without a password. `wsl -d {name} -u root` is the administrator there."
        ));
        Ok(account.to_owned())
    }

    /// Hold the disk of a distribution that nobody has used yet to what the drive can give.
    pub fn shrink(&self, host: &Host, facts: &Facts, notes: &mut Vec<String>) {
        let (Growth::To(room), true) = (host.growth(facts.disk), facts.is_new()) else {
            return;
        };
        let name = self.name;
        let ran = self
            .side
            .wsl(&["--manage", name, "--resize", &format!("{room}GB")], None);
        if !ran.ok {
            notes.push(format!(
                "The disk of {name} could not be held to {room} GB, and may fill the drive: {}",
                said(&ran)
            ));
        }
    }

    /// The installer may end well and leave no cdeck: it takes what is published.
    fn put_cdeck(&self) -> Result<Facts, CliError> {
        let name = self.name;
        (self.side.tell)(&format!("Installing cdeck in {name}..."));
        let ran = self.script(false, &look::installer());
        let facts = self.facts()?;
        if ran.ok && facts.cdeck.is_some() {
            return Ok(facts);
        }
        let error = failed(&format!("cdeck could not be installed in {name}."), &ran);
        Err(if ran.ok {
            error.with_hint(NOT_PUT)
        } else {
            error
        })
    }

    /// Put in what is missing: the programs, cdeck, and leave to run with nobody signed in there.
    pub fn fill(&self, mut facts: Facts, notes: &mut Vec<String>) -> Result<Facts, CliError> {
        let name = self.name;
        let missing = facts.missing();
        if !missing.is_empty() {
            (self.side.tell)(&format!("Installing {} in {name}...", missing.join(", ")));
            let ran = self.script(true, look::PACKAGES);
            if !ran.ok {
                return Err(failed(
                    &format!("{} could not be installed in {name}.", missing.join(", ")),
                    &ran,
                ));
            }
        }
        if !facts.lingers {
            let ran = self.side.wsl(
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
            let ran = self.script(false, look::BUS);
            if !ran.ok {
                notes.push(format!(
                    "A box in {name} is not held to its limits: your session bus there does not start ({}).",
                    look::said(&ran)
                ));
            }
        }
        if facts.cdeck.is_none() {
            facts = self.put_cdeck()?;
        } else if !missing.is_empty() {
            facts = self.facts()?;
        }
        Ok(facts)
    }
}
