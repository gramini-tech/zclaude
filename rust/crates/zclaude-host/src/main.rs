//! zclaude-host, a prototype: runs a program (Claude Code by default) under a
//! bar on the terminal's bottom row, with its output passed straight through.
//!
//! `zclaude-host [-- program args...]`. Without a terminal on both ends it runs
//! the program directly, untouched.

mod bar;
mod filter;
mod host;
mod keys;

use std::io::IsTerminal;
use std::process::{Command, ExitCode};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let command = match args.iter().position(|arg| arg == "--") {
        Some(at) => args.get(at + 1..).unwrap_or_default().to_vec(),
        None if args.is_empty() => vec!["claude".to_string()],
        None => args,
    };
    if command.is_empty() {
        eprintln!("zclaude-host: no program to run");
        return ExitCode::from(2);
    }
    if !(std::io::stdin().is_terminal() && std::io::stdout().is_terminal()) {
        let Some((program, rest)) = command.split_first() else {
            return ExitCode::from(2);
        };
        let status = Command::new(program).args(rest).status();
        return status
            .ok()
            .and_then(|status| status.code())
            .and_then(|code| u8::try_from(code).ok())
            .map_or(ExitCode::FAILURE, ExitCode::from);
    }
    match host::run(&command) {
        Ok(code) => ExitCode::from(u8::try_from(code).unwrap_or(1)),
        Err(error) => {
            eprintln!("zclaude-host: {error:#}");
            ExitCode::FAILURE
        }
    }
}
