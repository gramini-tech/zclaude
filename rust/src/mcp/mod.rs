//! `cdeck mcp`: a stdio MCP server with one tool, `antigravity_task`, that hands a whole
//! research task to an agent in a session of its own; `cdeck setup mcp`, which registers it (and a subagent
//! that uses it) in Claude Code's config.

mod entry;
mod logins;
mod plugins;
pub(crate) mod register;
mod server;
mod servers;
mod task;

use std::io::{BufRead as _, BufReader, Write as _};
use std::rc::Rc;

use tokio::sync::mpsc::unbounded_channel;

use crate::model::cli::{Outcome, Parsed};
use crate::model::env::Env;
use crate::model::paths::Home;

pub use register::{AgentFile, SERVER_KEY};
pub use server::{SERVER_NAME, TOOL};

/// `cdeck mcp`: serve MCP on stdin and stdout until the client closes the pipe. Nothing but
/// protocol goes to stdout.
pub fn serve_stdio(env: &Env) -> std::process::ExitCode {
    let home = match Home::from_env(env) {
        Ok(home) => home,
        Err(error) => {
            eprintln!("cdeck mcp: {error}");
            return std::process::ExitCode::FAILURE;
        }
    };
    let cwd = std::env::current_dir().unwrap_or_default();
    let backend = Rc::new(task::Backend::live(home, env.clone(), cwd));

    let (in_tx, in_rx) = unbounded_channel::<Option<String>>();
    std::thread::spawn(move || {
        for line in BufReader::new(std::io::stdin()).lines() {
            let Ok(line) = line else { break };
            if in_tx.send(Some(line)).is_err() {
                return;
            }
        }
        let _ = in_tx.send(None);
    });
    let (out_tx, mut out_rx) = unbounded_channel::<String>();
    let writer = std::thread::spawn(move || {
        let mut stdout = std::io::stdout();
        while let Some(line) = out_rx.blocking_recv() {
            if writeln!(stdout, "{line}")
                .and_then(|()| stdout.flush())
                .is_err()
            {
                break;
            }
        }
    });
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("cdeck mcp: {error}");
            return std::process::ExitCode::FAILURE;
        }
    };
    let local = tokio::task::LocalSet::new();
    local.block_on(&runtime, server::serve(in_rx, out_tx, backend));
    let _ = writer.join();
    std::process::ExitCode::SUCCESS
}

/// Whether a `cdeck setup` is about something of these.
#[must_use]
pub fn is_asked(parsed: &Parsed) -> bool {
    matches!(parsed.arg(0), Some("mcp" | "plugin"))
}

/// `cdeck setup mcp` and `cdeck setup plugin`.
pub fn command(parsed: &Parsed, env: &Env) -> Outcome {
    if parsed.arg(0) == Some("plugin") {
        plugins::command(parsed, env)
    } else {
        register::command(parsed, env)
    }
}

// The agent that stands in for Antigravity is a shell script.
#[cfg(unix)]
#[cfg(test)]
mod server_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_setup_is_about_servers_or_plugins_by_its_first_word_alone() {
        let asked = |words: &[&str]| {
            let words: Vec<String> = words.iter().map(|word| (*word).to_owned()).collect();
            is_asked(&crate::model::cli::parse(&words).unwrap())
        };
        assert!(asked(&["setup", "mcp", "list"]) && asked(&["setup", "plugin"]));
        assert!(!asked(&["setup", "wsl"]) && !asked(&["setup"]) && !asked(&["setup", "x", "mcp"]));
    }
}
