//! `cdeck fleet <name>`: this machine comes into the fleet of that name.

use std::thread::sleep;
use std::time::Duration;

use serde_json::{Value, json};

use super::{connect, text};
use crate::model::api::Client;
use crate::model::cli::{self, CliError, Outcome, Parsed, exit};
use crate::model::env::Env;
use crate::ui::wizard;

const LOOK: Duration = Duration::from_millis(300);

pub fn run(parsed: &Parsed, env: &Env, name: &str) -> Outcome {
    let client = connect(env)?;
    cli::info(&format!("Looking for the fleet {name} ..."));
    let done = client.post(
        "fleet/join",
        &json!({ "name": name, "at": parsed.value("at") }),
    )?;
    let host = text(&done, "host");
    if done.get("in").is_some() {
        cli::success(&format!("This machine is in {name}."));
    } else if host.is_empty() {
        cli::success(&format!(
            "No other machine answered to that name, so {name} is new, with this one in it."
        ));
        cli::info("If there is one, name a machine of it: cdeck fleet <name> --at <machine>");
    } else {
        cli::info(&format!(
            "{host} is in it, and shows on every deck that this machine asks."
        ));
        follow(&client, host)?;
        cli::success(&format!("This machine is in {name}."));
    }
    Ok(exit::OK)
}

/// Show the digits, have them confirmed here, and wait until this machine is in.
fn follow(client: &Client, host: &str) -> Result<(), CliError> {
    let mut is_shown = false;
    loop {
        let joining = client.get("fleet")?;
        let joining = joining.get("joining").cloned().unwrap_or_default();
        let digits = text(&joining, "digits");
        if !is_shown && !digits.is_empty() {
            is_shown = true;
            cli::info(&format!(
                "Accept it there: cdeck fleet accept, or on its page. Both show {digits}."
            ));
            if joining.get("confirm") == Some(&Value::Bool(true)) {
                let is_same = is_same(host, digits)?;
                client.post("fleet/confirm", &json!({ "yes": is_same }))?;
            }
        }
        match text(&joining, "stage") {
            "asks" => sleep(LOOK),
            "in" => return Ok(()),
            _ => {
                return Err(CliError::new(
                    exit::AUTH,
                    format!("Not joined: {}.", text(&joining, "why")),
                ));
            }
        }
    }
}

/// Whoever answers to the name of a fleet could be a stranger: its programs would run here.
fn is_same(host: &str, digits: &str) -> Result<bool, CliError> {
    if !cli::interactive() {
        cli::info("Say on this machine's page that they are the same: cdeck open");
        return Err(CliError::usage(
            "The digits have to be confirmed at a terminal.",
        ));
    }
    let question = format!("Does {host} show {digits} too?");
    let choices = [("Yes, the same", "yes"), ("No", "no")];
    Ok(wizard::choose(&question, &choices, "yes")? == "yes")
}
