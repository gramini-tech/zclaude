//! `cdeck fleet key set|remove|list`: the keys that commands of every session, on every machine, find
//! among their variables.

use std::io::Read as _;

use serde_json::{Value, json};

use super::fleet::rows;
use super::{connect, fleet_there};
use crate::fleet::variables::fault_in;
use crate::model::cli::{self, CliError, Outcome, Parsed, exit};
use crate::model::env::Env;
use crate::ui::input::Password;
use crate::ui::wizard;

pub const WAYS: &str = "cdeck fleet key set <NAME> | remove <NAME> | list";

pub fn run(parsed: &Parsed, env: &Env) -> Outcome {
    match (parsed.arg(1), parsed.arg(2)) {
        // Asked over ssh by `fleet add`.
        (None, _) => fleet_there::key(env),
        (Some("list"), None) => list(env),
        (Some("set"), Some(name)) => set(name, env),
        (Some("remove"), Some(name)) => {
            connect(env)?.post("fleet/key", &json!({ "name": name }))?;
            cli::success(&format!(
                "{name} is gone from every machine. Sessions that run keep it until they end."
            ));
            Ok(exit::OK)
        }
        _ => Err(CliError::usage("That is not a way to use it.").with_hint(WAYS)),
    }
}

fn list(env: &Env) -> Outcome {
    let keys = rows(&connect(env)?.get("fleet")?, "keys");
    keys.iter().filter_map(Value::as_str).for_each(cli::out);
    if keys.is_empty() {
        cli::info("No key yet: cdeck fleet key set GH_TOKEN");
    }
    Ok(exit::OK)
}

/// Asked of the person, who types it unseen.
fn typed(name: &str) -> Result<String, CliError> {
    let question = format!("{name}:");
    let mut view = Password::new(&question).masked('*');
    wizard::ask_secret(&mut view, "A key")
}

/// All of the standard input.
pub(super) fn piped() -> Result<String, CliError> {
    let mut piped = String::new();
    let read = std::io::stdin().read_to_string(&mut piped);
    read.map_err(|why| CliError::internal(why.to_string()))?;
    Ok(piped)
}

/// A key on a command line would be in the shell's history, so it is typed or piped in.
fn value(name: &str) -> Result<String, CliError> {
    let typed = cli::interactive().then(|| typed(name));
    typed.unwrap_or_else(piped)
}

fn set(name: &str, env: &Env) -> Outcome {
    if let Some(fault) = fault_in(name) {
        return Err(CliError::usage(fault));
    }
    let value = value(name)?;
    let value = value.trim();
    if value.is_empty() {
        return Err(
            CliError::usage(format!("{name} has no value, so nothing was kept."))
                .with_hint("To remove it: cdeck fleet key remove <NAME>"),
        );
    }
    connect(env)?.post("fleet/key", &json!({ "name": name, "value": value }))?;
    cli::success(&format!(
        "Commands of every session that starts from now find {name}, on every machine."
    ));
    Ok(exit::OK)
}
