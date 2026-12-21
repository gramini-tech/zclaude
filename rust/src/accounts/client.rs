//! The command line's reach into the daemon: one connection per command, and
//! the profile a command names.

use std::time::Duration;

use crate::model::api::Client;
use crate::model::cli::CliError;
use crate::model::env::Env;
use crate::model::paths::Home;
use serde_json::Value;

/// Connect to this home's daemon; its absence is Node's "not running" failure.
pub fn connect(env: &Env) -> Result<Client, CliError> {
    let home = Home::from_env(env).map_err(|e| CliError::internal(e.to_string()))?;
    Ok(Client::connect(&home)?.with_timeout(Duration::from_secs(60)))
}

/// `DELETE` with a JSON body (the core client's `delete` sends none).
pub fn delete_with(client: &Client, path: &str, body: &Value) -> Result<Value, CliError> {
    Ok(client.call("DELETE", path, Some(body))?)
}

/// A field of a JSON reply, or the empty string.
#[must_use]
pub fn text(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

/// The record of the profile a command names (`requireProfile`'s message when it does not exist).
pub fn profile(client: &Client, name: &str, what: Option<&str>) -> Result<Value, CliError> {
    if name.is_empty() {
        return Err(CliError::usage("Which profile?")
            .with_hint("Run `zclaude account list` to see the names."));
    }
    let value = client.get(&format!("profiles/{name}"))?;
    if value.get("provider").and_then(Value::as_str) == Some("local")
        && let Some(what) = what
    {
        return Err(crate::accounts::local::not_primary(
            name,
            what,
            value
                .get("standIn")
                .and_then(Value::as_str)
                .and_then(crate::model::tiers::Tier::parse),
        ));
    }
    Ok(value)
}

/// Every profile's name, in list order.
pub fn names(client: &Client) -> Result<Vec<String>, CliError> {
    let list = client.get("profiles")?;
    Ok(list
        .as_array()
        .into_iter()
        .flatten()
        .filter(|row| row.get("builtin") != Some(&Value::Bool(true)))
        .filter_map(|row| row.get("name").and_then(Value::as_str).map(str::to_owned))
        .collect())
}
