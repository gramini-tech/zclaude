//! The commands: each parses its arguments, calls the daemon's API and prints.

mod accounts;
mod boxes;
mod fleet;
mod fleet_add;
mod fleet_browsers;
mod fleet_code;
mod fleet_join;
mod fleet_kept;
mod fleet_keys;
mod fleet_logins;
mod fleet_out;
mod fleet_place;
mod fleet_show;
mod fleet_sign_in;
mod fleet_there;
mod house;
mod machines;
mod moving;
mod one_session;
mod run;
mod sessions;
mod slop;
mod state;
mod stats;
mod usage;

use crate::model::api::Client;
use crate::model::cli::{self, CliError, Outcome, Parsed, exit};
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::session::ids::SessionId;
use crate::ui::wizard;
use serde_json::Value;

/// Run the command `parsed` names (the binary sends only this area's).
pub fn run(parsed: &Parsed, env: &Env) -> Outcome {
    match parsed.command.as_str() {
        "use" => accounts::use_command(parsed, env),
        "pin" => accounts::pin_command(parsed, env),
        "mode" | "off" | "on" => state::run(parsed, env),
        "sessions" => of_sessions(parsed, env),
        "machines" => machines::run(parsed, env),
        "fleet" => fleet::run(parsed, env),
        "usage" => usage::usage(parsed, env),
        "stats" => stats::run(parsed, env),
        "run" => run::run(parsed, env),
        "box" => boxes::run(parsed, env),
        "move" => moving::run(parsed, env),
        "house" | "remember" | "rules" => house::run(parsed, env),
        "slop" => slop::run(parsed),
        other => Err(CliError::internal(format!(
            "`cdeck {other}` is not an ops command"
        ))),
    }
}

/// All sessions, or the one that is named.
fn of_sessions(parsed: &Parsed, env: &Env) -> Outcome {
    if parsed.arg(0).is_some() {
        one_session::run(parsed, env)
    } else {
        sessions::sessions(parsed, env)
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

/// Whether to do what `question` asks: with `--yes`, or when the person here says so. `choices`: the
/// word that does it, and the one that leaves everything as it is.
fn is_wanted(parsed: &Parsed, question: &str, [yes, no]: [&str; 2]) -> Result<(), CliError> {
    if parsed.flag("yes") {
        return Ok(());
    }
    if !cli::interactive() {
        return Err(CliError::usage("Without a terminal that needs --yes."));
    }
    match wizard::choose(question, &[(no, "no"), (yes, "yes")], "no")?.as_str() {
        "yes" => Ok(()),
        _ => Err(CliError::new(exit::INTERRUPTED, "Nothing changed.")),
    }
}

/// The text field of a reply, or empty.
fn text<'a>(value: &'a Value, field: &str) -> &'a str {
    value.get(field).and_then(Value::as_str).unwrap_or_default()
}

/// A session as a person names it, `<id>` or `<machine>/<id>`, and the client that speaks to the
/// machine it works on.
pub(crate) fn session_at(client: Client, word: &str) -> Result<(Client, SessionId), CliError> {
    let (client, word) = match word.split_once('/') {
        Some((machine, word)) => (client.on(machine.trim()), word),
        None => (client, word),
    };
    let id = session_of(&client, word)?;
    Ok((client, id))
}

/// The session a person means: its id, or as much of the start of it as fits no other.
pub(crate) fn session_of(client: &Client, word: &str) -> Result<SessionId, CliError> {
    let word = word.trim();
    let all = client.get("sessions")?;
    let teams = all.get("teams").and_then(Value::as_array);
    let ids = teams.into_iter().flatten();
    let ids: Vec<&str> = ids
        .filter_map(|team| team.pointer("/opened/id")?.as_str())
        .collect();
    if ids.contains(&word) {
        return Ok(word.into());
    }
    let mut fits = ids
        .iter()
        .filter(|id| !word.is_empty() && id.starts_with(word));
    match (fits.next(), fits.next()) {
        (Some(id), None) => Ok((*id).into()),
        (Some(_), Some(_)) => Err(CliError::usage(format!(
            "More than one session starts with {word}."
        ))),
        // One that went on as another is not listed, and is there under its whole name.
        (None, _) => match SessionId::from(word) {
            id if id.is_safe() && client.get(&format!("sessions/{id}")).is_ok() => Ok(id),
            _ => Err(CliError::usage(format!("There is no session {word}."))
                .with_hint("`cdeck sessions` lists them.")),
        },
    }
}
