//! `cdeck setup mcp list|add|remove|login|logout`: the MCP servers that Native uses in a folder.
//! It has those of Claude Code too, which stay in Claude Code's files.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::entry::entry;
use super::logins::{login, logout, look};
use crate::model::cli::{self, CliError, Outcome, Parsed, exit};
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::native::boot::Places;
use crate::native::boot::servers::of;
use crate::native::mcp::{How, Server, kit, own};

pub const USAGE: &str = "cdeck setup mcp list | add (lists what cdeck knows by name) | add <known name> | add <name> <address> | add <name> -- <command> | remove <name> | login <name> | logout <name>";

pub fn command(parsed: &Parsed, env: &Env) -> Outcome {
    let name = parsed.arg(1).map(str::trim).filter(|name| !name.is_empty());
    match (parsed.arg(0), name) {
        (Some("list"), None) => list(parsed, env),
        (Some("add"), None) => {
            addable();
            Ok(exit::OK)
        }
        (Some("add"), Some(name)) => add(name, parsed, env),
        (Some("remove"), Some(name)) => remove(name, parsed, env),
        (Some("login"), Some(name)) => login(name, parsed, env),
        (Some("logout"), Some(name)) => logout(name, env),
        _ => Err(CliError::usage(USAGE)),
    }
}

pub(super) fn places(env: &Env) -> Result<Places, CliError> {
    let home = Home::from_env(env).map_err(|e| CliError::internal(e.to_string()))?;
    let cwd = std::env::current_dir().map_err(|e| CliError::internal(e.to_string()))?;
    Ok(Places::of(&cwd, &home, env))
}

pub fn here(env: &Env) -> Result<(Vec<Server>, Vec<String>), CliError> {
    of(&places(env)?, env).map_err(|fault| CliError::internal(fault.to_string()))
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

/// The servers that cdeck knows by name.
fn addable() {
    for (name, known) in kit::known() {
        cli::out(&format!("{name}  {}", known.about));
    }
    for how in kit::instead().values() {
        cli::out(how);
    }
    cli::info("`cdeck setup mcp add <name>` puts one of them on Native's list.");
}

fn add(name: &str, parsed: &Parsed, env: &Env) -> Outcome {
    if parsed.arg(2).is_none()
        && parsed.passthrough.is_empty()
        && (kit::known().contains_key(name) || kit::instead().contains_key(name))
    {
        return add_known(name, env);
    }
    let entry = entry(parsed)?;
    own::may_be(name, &entry).map_err(CliError::usage)?;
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

/// Where something is fetched.
pub(super) fn runtime() -> Result<tokio::runtime::Runtime, CliError> {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .map_err(|e| CliError::internal(e.to_string()))
}

/// One that cdeck knows by its name: a program of its own is fetched.
fn add_known(name: &str, env: &Env) -> Outcome {
    let home = places(env)?.home;
    cli::info(&format!("Adding {name} ..."));
    let said = runtime()?.block_on(kit::add(&home, name));
    cli::success(&said.map_err(CliError::internal)?);
    Ok(exit::OK)
}

fn remove(name: &str, parsed: &Parsed, env: &Env) -> Outcome {
    let file = file(parsed, env)?;
    let home = places(env)?.home;
    if !kit::remove(&home, &file, name).map_err(CliError::internal)? {
        return Err(
            CliError::usage(format!("{} has no {name}.", file.display()))
                .with_hint("One of Claude Code's is removed with `claude mcp remove`."),
        );
    }
    cli::success(&format!("Removed {name} from {}.", file.display()));
    Ok(exit::OK)
}
