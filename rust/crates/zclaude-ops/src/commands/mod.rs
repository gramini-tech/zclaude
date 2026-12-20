//! The commands: each parses its arguments, calls the daemon's API and prints.

mod accounts;
mod sessions;
mod state;
mod usage;

use serde_json::Value;
use zclaude_core::api::Client;
use zclaude_core::cli::{CliError, Outcome, Parsed};
use zclaude_core::env::Env;
use zclaude_core::paths::Home;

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
        other => Err(CliError::internal(format!(
            "`zclaude {other}` is not an ops command"
        ))),
    }
}

/// The running daemon of this machine's zclaude home.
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

/// Percent-encode a query value.
fn encode(value: &str) -> String {
    value
        .bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-._~/".contains(&b) {
                char::from(b).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_values_are_percent_encoded() {
        assert_eq!(encode("/a b/ü&x"), "/a%20b/%C3%BC%26x");
    }
}
