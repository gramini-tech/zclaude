//! Running another program's command where a test can stand in for it.

use std::process::Command;
use std::time::Duration;

use super::proc;

/// What one command said; the program's answer is data, never an error.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Ran {
    pub ok: bool,
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

/// Runs a command; a test puts its own in.
pub trait Run {
    fn run(&self, program: &str, args: &[&str], input: Option<&str>) -> Ran;
}

const COMMAND_TIMEOUT: Duration = Duration::from_secs(15);

/// The real one: the command from `PATH`, a 15 s limit.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemRun;

impl Run for SystemRun {
    fn run(&self, program: &str, args: &[&str], input: Option<&str>) -> Ran {
        let ran = proc::run(Command::new(program).args(args), input, COMMAND_TIMEOUT);
        Ran::of(program, ran)
    }
}

impl Ran {
    fn of(program: &str, ran: std::io::Result<proc::Ran>) -> Self {
        let failed = |how: &str| Self {
            stderr: format!("{program} {how}"),
            ..Self::default()
        };
        match ran {
            Err(_) => failed("could not be started"),
            Ok(ran) if ran.timed_out => failed("timed out"),
            Ok(ran) => Self {
                ok: ran.ok,
                code: ran.code,
                stdout: ran.stdout,
                stderr: ran.stderr,
            },
        }
    }
}
