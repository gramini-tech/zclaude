//! `cdeck setup mcp list|add|remove|login|logout`: the MCP servers that Native uses in a folder.
//! It has those of Claude Code too, which stay in Claude Code's files.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::entry::{entry, given};
use crate::accounts::client::{connect, text};
use crate::accounts::cmd_follow::follow;
use crate::model::cli::{self, CliError, Outcome, Parsed, exit};
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::native::boot::Places;
use crate::native::boot::servers::of;
use crate::native::mcp::{Given, How, Http, Server, own};

pub const USAGE: &str = "cdeck setup mcp list | add <name> <address> | add <name> -- <command> | remove <name> | login <name> | logout <name>";

pub fn command(parsed: &Parsed, env: &Env) -> Outcome {
    let name = parsed.arg(1).map(str::trim).filter(|name| !name.is_empty());
    match (parsed.arg(0), name) {
        (Some("list"), None) => list(parsed, env),
        (Some("add"), Some(name)) => add(name, parsed, env),
        (Some("remove"), Some(name)) => remove(name, parsed, env),
        (Some("login"), Some(name)) => login(name, parsed, env),
        (Some("logout"), Some(name)) => logout(name, env),
        _ => Err(CliError::usage(USAGE)),
    }
}

fn places(env: &Env) -> Result<Places, CliError> {
    let home = Home::from_env(env).map_err(|e| CliError::internal(e.to_string()))?;
    let cwd = std::env::current_dir().map_err(|e| CliError::internal(e.to_string()))?;
    Ok(Places::of(&cwd, &home, env))
}

fn here(env: &Env) -> Result<(Vec<Server>, Vec<String>), CliError> {
    of(&places(env)?, env).map_err(|fault| CliError::internal(fault.to_string()))
}

/// How a login stands, as the daemon has it.
fn look(url: &str, env: &Env) -> Result<Value, CliError> {
    let asked = json!({ "step": "look", "url": url });
    Ok(connect(env)?.post("mcp/login", &asked)?)
}

fn list(parsed: &Parsed, env: &Env) -> Outcome {
    let (servers, waiting) = here(env)?;
    let mut rows = Vec::new();
    for server in &servers {
        let (what, signed) = match &server.how {
            How::Program { command, args, .. } => (format!("{command} {}", args.join(" ")), None),
            How::Http(http) => {
                let stands = look(&http.url, env).ok();
                let signed = stands.is_some_and(|s| s.get("signedIn") == Some(&Value::Bool(true)));
                (http.url.clone(), Some(signed))
            }
        };
        rows.push((&server.name, what, signed));
    }
    if parsed.flag("json") {
        let rows = rows
            .iter()
            .map(|(name, what, signed)| json!({ "name": name, "runs": what, "signedIn": signed }))
            .collect::<Vec<_>>();
        cli::print_json(&json!({ "servers": rows, "waiting": waiting }));
        return Ok(exit::OK);
    }
    if rows.is_empty() && waiting.is_empty() {
        cli::info(
            "There is none here. `cdeck setup mcp add <name> <address>` puts one on the list.",
        );
    }
    for (name, what, signed) in rows {
        let signed = if signed == Some(true) {
            "  (signed in)"
        } else {
            ""
        };
        cli::out(&format!("{name}  {}{signed}", what.trim()));
    }
    for name in waiting {
        cli::out(&format!(
            "{name}  (the project's own; a session here asks whether to trust it)"
        ));
    }
    Ok(exit::OK)
}

/// The list that a command changes: the one for everything, or that of the project in `--dir`.
fn file(parsed: &Parsed, env: &Env) -> Result<PathBuf, CliError> {
    Ok(match parsed.value("dir") {
        Some(dir) => own::of_project(Path::new(dir)),
        None => own::everywhere(&places(env)?.home),
    })
}

fn add(name: &str, parsed: &Parsed, env: &Env) -> Outcome {
    let is_name = |c: char| c.is_ascii_alphanumeric() || "-_".contains(c);
    if !name.chars().all(is_name) {
        return Err(CliError::usage(
            "A server's name has letters, digits, - and _ only.",
        ));
    }
    let entry = entry(parsed)?;
    if Server::of(name, &entry, &|_| None).is_none() {
        return Err(CliError::usage(
            "An address begins with https:// or http://.",
        ));
    }
    let is_web = entry.get("url").is_some();
    let file = file(parsed, env)?;
    let had = own::add(&file, name, entry).map_err(CliError::internal)?;
    let done = if had { "Changed" } else { "Added" };
    cli::success(&format!("{done} {name} in {}.", file.display()));
    if is_web {
        cli::info(&format!(
            "If it wants a sign-in: `cdeck setup mcp login {name}`."
        ));
    }
    Ok(exit::OK)
}

fn remove(name: &str, parsed: &Parsed, env: &Env) -> Outcome {
    let file = file(parsed, env)?;
    if !own::remove(&file, name).map_err(CliError::internal)? {
        return Err(
            CliError::usage(format!("{} has no {name}.", file.display()))
                .with_hint("One of Claude Code's is removed with `claude mcp remove`."),
        );
    }
    cli::success(&format!("Removed {name} from {}.", file.display()));
    Ok(exit::OK)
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

fn login(name: &str, parsed: &Parsed, env: &Env) -> Outcome {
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

fn logout(name: &str, env: &Env) -> Outcome {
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
