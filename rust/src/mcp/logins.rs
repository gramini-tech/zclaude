//! `cdeck setup mcp login|logout`: the person's logins to MCP servers, which the daemon keeps.

use serde_json::{Value, json};

use super::entry::given;
use super::servers::here;
use crate::accounts::client::{connect, text};
use crate::accounts::cmd_follow::follow;
use crate::model::cli::{self, CliError, Outcome, Parsed, exit};
use crate::model::env::Env;
use crate::native::mcp::{Given, How, Http};

/// How a login stands, as the daemon has it.
pub fn look(url: &str, env: &Env) -> Result<Value, CliError> {
    let asked = json!({ "step": "look", "url": url });
    Ok(connect(env)?.post("mcp/login", &asked)?)
}

/// The server of this name that has an address.
fn web(name: &str, env: &Env) -> Result<Http, CliError> {
    let (servers, _) = here(env)?;
    let found = servers.into_iter().find(|server| server.name == name);
    match found.map(|server| server.how) {
        Some(How::Http(http)) => Ok(http),
        Some(How::Program { .. }) => Err(CliError::usage(format!(
            "{name} is a program on this machine, which signs in by itself."
        ))),
        None => Err(CliError::usage(format!("There is no server {name} here."))
            .with_hint("`cdeck setup mcp list` shows those there are.")),
    }
}

pub fn login(name: &str, parsed: &Parsed, env: &Env) -> Outcome {
    let http = web(name, env)?;
    let given = given(parsed, http.given)?;
    let result = signed_in(name, &http.url, &given, parsed, env)?;
    if result.get("ok") != Some(&Value::Bool(true)) {
        let why = CliError::new(exit::AUTH, text(&result, "why"));
        return Err(why.with_hint(text(&result, "fix")));
    }
    cli::success(&format!(
        "Signed in to {name}. Sessions use it from now on."
    ));
    Ok(exit::OK)
}

/// Have the daemon sign in to the server at `url`, and follow it; what came of it.
fn signed_in(
    name: &str,
    url: &str,
    given: &Given,
    parsed: &Parsed,
    env: &Env,
) -> Result<Value, CliError> {
    let client = connect(env)?;
    let does = |step: Value| client.post("mcp/login", &step);
    does(json!({ "step": "start", "url": url, "given": given }))?;
    let look = || Ok(look(url, env)?.get("flow").cloned().unwrap_or_default());
    let paste = |code: &str| {
        let pasted = does(json!({ "step": "code", "url": url, "code": code }));
        Ok(pasted.map(|_| ())?)
    };
    follow(name, parsed, &look, &paste)
}

pub fn logout(name: &str, env: &Env) -> Outcome {
    let url = web(name, env)?.url;
    let done = connect(env)?.post("mcp/login", &json!({ "step": "logout", "url": url }))?;
    let removed = done.get("removed").and_then(Value::as_array);
    if removed.is_some_and(|from| !from.is_empty()) {
        cli::success(&format!("Signed out of {name}."));
    } else {
        cli::info(&format!("Nobody was signed in to {name}."));
    }
    Ok(exit::OK)
}
