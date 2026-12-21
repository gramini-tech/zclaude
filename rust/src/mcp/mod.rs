//! `zclaude mcp`: a stdio MCP server with one tool, `antigravity_task`, that hands a whole
//! research task to `agy` over ACP; `zclaude setup mcp`, which registers it (and a subagent
//! that uses it) in Claude Code's config; and `zclaude setup editor --acp`, which points Zed
//! and `JetBrains` at `agy acp`.

mod acp_editor;
pub mod logins;
mod register;
mod server;
mod task;

use std::io::{BufRead as _, BufReader, Write as _};
use std::rc::Rc;

use tokio::sync::mpsc::unbounded_channel;

use crate::model::cli::{CliError, Outcome, Parsed};
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::model::tiers::Tiers;
use crate::providers::harness::antigravity::Antigravity;

pub use register::{AgentFile, SERVER_KEY};
pub use server::{SERVER_NAME, TOOL};

/// `zclaude mcp`: serve MCP on stdin and stdout until the client closes the pipe. Nothing but
/// protocol goes to stdout.
pub fn serve_stdio(env: &Env) -> std::process::ExitCode {
    let home = match Home::from_env(env) {
        Ok(home) => home,
        Err(error) => {
            eprintln!("zclaude mcp: {error}");
            return std::process::ExitCode::FAILURE;
        }
    };
    let cwd = std::env::current_dir().unwrap_or_default();
    let harness = Antigravity::new(Tiers::load(&home));
    let backend = Rc::new(task::Backend::live(home, cwd, harness));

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
            eprintln!("zclaude mcp: {error}");
            return std::process::ExitCode::FAILURE;
        }
    };
    let local = tokio::task::LocalSet::new();
    local.block_on(&runtime, server::serve(in_rx, out_tx, backend));
    let _ = writer.join();
    std::process::ExitCode::SUCCESS
}

/// `zclaude setup mcp` and `zclaude setup editor --acp`.
pub fn command(parsed: &Parsed, env: &Env) -> Outcome {
    match parsed.arg(0) {
        Some("mcp") => register::command(parsed, env),
        Some("editor") => acp_editor::command(parsed, env),
        _ => Err(CliError::usage("not an mcp command")),
    }
}

#[cfg(test)]
mod server_tests;
