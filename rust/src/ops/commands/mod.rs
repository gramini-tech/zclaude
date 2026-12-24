//! The commands: each parses its arguments, calls the daemon's API and prints.

mod accounts;
mod run;
mod sessions;
mod state;
mod usage;

use crate::model::api::Client;
use crate::model::cli::{CliError, Outcome, Parsed};
use crate::model::env::Env;
use crate::model::paths::Home;
use serde_json::Value;

/// Run the command `parsed` names (the binary sends only this area's).
pub fn run(parsed: &Parsed, env: &Env) -> Outcome {
    match parsed.command.as_str() {
        "use" => accounts::use_command(parsed, env),
        "pin" => accounts::pin_command(parsed, env),
        "mode" => state::mode(parsed, env),
        "off" => state::off(parsed, env),
        "on" => state::on(parsed, env),
        "sessions" => sessions::sessions(parsed, env),
        "usage" => usage::usage(parsed, env),
        "run" => run::run(parsed, env),
        other => Err(CliError::internal(format!(
            "`cdeck {other}` is not an ops command"
        ))),
    }
}

/// The running daemon of this machine's cdeck home.
fn connect(env: &Env) -> Result<Client, CliError> {
    let home = Home::from_env(env).map_err(|e| CliError::internal(e.to_string()))?;
    Ok(Client::connect(&home)?)
}

fn home(env: &Env) -> Result<Home, CliError> {
    Home::from_env(env).map_err(|e| CliError::internal(e.to_string()))
}

/// The text field of a reply, or empty.
fn text<'a>(value: &'a Value, field: &str) -> &'a str {
    value.get(field).and_then(Value::as_str).unwrap_or_default()
}
