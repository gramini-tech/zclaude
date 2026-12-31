//! `cdeck fleet add <ssh host>`: a machine that can be reached over ssh comes into this one's fleet
//! without a click. ssh proves which machine it is, so the keys go over it both ways.

use std::process::Command;
use std::time::Duration;

use serde_json::{Value, json};

use super::{connect, text};
use crate::model::api::Client;
use crate::model::cli::{self, CliError, Outcome, exit};
use crate::model::env::Env;
use crate::model::proc::{self, Ran};
use crate::ui::wizard;

/// Where cdeck is on the other machine: installed (a shell over ssh often reads no profile), or by
/// its name (Windows).
const THERE: [&str; 2] = ["\"$HOME/.cdeck/bin/cdeck\"", "cdeck"];
const INSTALL: &str = "curl -fsSL https://gramini-tech.github.io/zclaude/install | bash";
/// Long enough to type a password or to accept a new host.
const ANSWER: Duration = Duration::from_secs(120);
const INSTALLING: Duration = Duration::from_secs(600);

struct Ssh<'a> {
    program: &'a str,
    host: &'a str,
}

impl Ssh<'_> {
    /// Run `line` there. An error is ssh's own: no such host, no answer, or not let in.
    fn run(&self, line: &str, input: Option<&str>, limit: Duration) -> Result<Ran, CliError> {
        let mut ssh = Command::new(self.program);
        ssh.args([
            "-o",
            "ConnectTimeout=15",
            "-o",
            "LogLevel=ERROR",
            "--",
            self.host,
            line,
        ]);
        let ran = proc::run(&mut ssh, input, limit);
        let ran = ran.map_err(|e| CliError::usage(format!("`ssh` could not start: {e}")))?;
        let why = match (ran.timed_out, ran.code) {
            (true, _) => "it did not answer in time".to_owned(),
            (_, Some(255)) => ran.text(),
            _ => return Ok(ran),
        };
        let host = self.host;
        Err(
            CliError::new(exit::NETWORK, format!("{host} was not reached: {why}"))
                .with_hint(format!("`ssh {host}` has to work first.")),
        )
    }

    /// Its cdeck, and what that says of itself. `None`: there is none, or one from before fleets.
    fn find(&self) -> Result<Option<(&'static str, Value)>, CliError> {
        for cdeck in THERE {
            let ran = self.run(&format!("{cdeck} fleet key"), None, ANSWER)?;
            // A login shell may print a greeting before it.
            let said = ran.stdout.find('{').and_then(|at| ran.stdout.get(at..));
            let said: Option<Value> = said.and_then(|said| serde_json::from_str(said).ok());
            if let Some(said) = said.filter(|said| said.get("member").is_some_and(Value::is_object))
            {
                return Ok(Some((cdeck, said)));
            }
        }
        Ok(None)
    }

    /// The same, installed where it is missing.
    fn found(&self) -> Result<(&'static str, Value), CliError> {
        if let Some(there) = self.find()? {
            return Ok(there);
        }
        self.install()?;
        let there = self.find()?;
        there.ok_or_else(|| CliError::internal(format!("cdeck does not answer on {}.", self.host)))
    }

    /// Hand it the store that `fleet add` made for it.
    fn gives(&self, cdeck: &str, store: &Value) -> Result<(), CliError> {
        let line = format!("{cdeck} fleet take");
        let ran = self.run(&line, Some(&store.to_string()), ANSWER)?;
        if ran.code == Some(0) {
            return Ok(());
        }
        Err(
            CliError::internal(format!("{} did not take it: {}", self.host, ran.text()))
                .with_hint("It is let in already; `cdeck fleet add` again sends it once more."),
        )
    }

    fn install(&self) -> Result<(), CliError> {
        let host = self.host;
        let by_hand = format!("Install it there first. On macOS or Linux: {INSTALL}");
        let question =
            format!("cdeck is missing on {host}, or older than this one. Install it there?");
        let choices = [("Yes, install it", "yes"), ("No", "no")];
        if !cli::interactive() || wizard::choose(&question, &choices, "yes")? != "yes" {
            return Err(
                CliError::usage(format!("There is no cdeck on {host} that knows fleets."))
                    .with_hint(by_hand),
            );
        }
        let ran = self.run(INSTALL, None, INSTALLING)?;
        if ran.code == Some(0) {
            return Ok(());
        }
        Err(
            CliError::internal(format!("It was not installed on {host}: {}", ran.text()))
                .with_hint(by_hand),
        )
    }
}

pub fn run(host: &str, env: &Env) -> Outcome {
    if host.is_empty() || host.starts_with('-') {
        return Err(
            CliError::usage(format!("\"{host}\" is not a machine's name."))
                .with_hint("cdeck fleet add <host>, as you would `ssh` to it."),
        );
    }
    let client = connect(env)?;
    let fleet = client.get("fleet")?;
    let ssh = Ssh {
        program: "ssh",
        host,
    };
    let is_new = is_taken_in(&client, &fleet, &ssh)?;
    let already = if is_new { "" } else { " already" };
    // A fleet that got its name a moment ago has it by now.
    let fleet = client.get("fleet")?;
    cli::success(&format!("{host} is in {}{already}.", text(&fleet, "name")));
    Ok(exit::OK)
}

/// `false`: it was in this fleet before.
fn is_taken_in(client: &Client, fleet: &Value, ssh: &Ssh) -> Result<bool, CliError> {
    let (cdeck, said) = ssh.found()?;
    if is_in(&said, text(fleet, "id"), ssh.host)? {
        return Ok(false);
    }
    let given = client.post("fleet/add", &json!({ "member": said.get("member") }))?;
    ssh.gives(cdeck, &given).map(|()| true)
}

/// Whether it is in this fleet. An error: it is in another one with other machines.
fn is_in(said: &Value, fleet: &str, host: &str) -> Result<bool, CliError> {
    if text(said, "fleet") == fleet {
        return Ok(true);
    }
    if said.get("others").and_then(Value::as_u64) == Some(0) {
        return Ok(false);
    }
    Err(
        CliError::usage(format!("{host} is in the fleet {}.", text(said, "name"))).with_hint(
            format!("It leaves that with `cdeck fleet leave` on {host}."),
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_machine_in_a_fleet_with_others_is_not_taken_out_of_it() {
        let said =
            |fleet: &str, others: u64| json!({ "fleet": fleet, "name": "work", "others": others });
        assert!(is_in(&said("a", 3), "a", "lab").unwrap());
        assert!(!is_in(&said("b", 0), "a", "lab").unwrap());
        assert!(is_in(&said("b", 1), "a", "lab").is_err());
    }
}
