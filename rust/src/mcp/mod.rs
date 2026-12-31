//! `cdeck mcp`: a stdio MCP server with one tool, `antigravity_task`, that hands a whole
//! research task to an agent in a session of its own; `cdeck mcp fleet`, the one for the other
//! machines and main agents, which cdeck gives to each harness itself; `cdeck setup mcp`, which registers it (and a subagent
//! that uses it) in Claude Code's config.

mod entry;
mod fleet;
mod logins;
mod plugins;
pub(crate) mod register;
mod server;
mod servers;
mod task;

use std::io::{BufRead as _, BufReader, Write as _};
use std::process::ExitCode;
use std::rc::Rc;

use serde_json::{Value, json};
use tokio::sync::mpsc::unbounded_channel;

use crate::harness::desk;
use crate::model::cli::{Outcome, Parsed};
use crate::model::env::Env;
use crate::model::paths::Home;

pub use register::{AgentFile, SERVER_KEY};
pub use task::{SERVER_NAME, TOOL};

/// What a call returns to the MCP client.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolResult {
    pub text: String,
    pub is_error: bool,
}

impl ToolResult {
    pub(super) const fn ok(text: String) -> Self {
        Self {
            text,
            is_error: false,
        }
    }

    pub(super) fn error(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            is_error: true,
        }
    }

    /// The `tools/call` result body.
    #[must_use]
    pub fn to_value(&self) -> Value {
        json!({ "content": [{ "type": "text", "text": self.text }], "isError": self.is_error })
    }
}

/// `cdeck mcp` and `cdeck mcp fleet`: serve MCP on stdin and stdout until the client closes the
/// pipe. `None`: `argv` asks for something else.
#[must_use]
pub fn served(argv: &[String], env: &Env) -> Option<ExitCode> {
    let (verb, rest) = argv.split_first()?;
    match rest {
        _ if verb != desk::VERB[0] => None,
        [] => Some(antigravity(env)),
        [which] if which == desk::VERB[1] => Some(on_stdio(Rc::new(fleet::Fleet::live(env)))),
        _ => None,
    }
}

fn antigravity(env: &Env) -> ExitCode {
    let home = match Home::from_env(env) {
        Ok(home) => home,
        Err(error) => return failed(&error),
    };
    let cwd = std::env::current_dir().unwrap_or_default();
    on_stdio(Rc::new(task::Backend::live(home, env.clone(), cwd)))
}

fn failed(why: &dyn std::fmt::Display) -> ExitCode {
    eprintln!("cdeck mcp: {why}");
    ExitCode::FAILURE
}

/// Nothing but protocol goes to stdout.
fn on_stdio(server: Rc<impl server::Offers>) -> ExitCode {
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
        Err(error) => return failed(&error),
    };
    let local = tokio::task::LocalSet::new();
    local.block_on(&runtime, server::serve(in_rx, out_tx, server));
    let _ = writer.join();
    ExitCode::SUCCESS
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
