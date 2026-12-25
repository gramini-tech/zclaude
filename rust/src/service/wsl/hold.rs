//! `cdeck setup wsl hold`, the service: a distribution sleeps 15 seconds after its last process
//! from Windows has ended, with the daemon and the sessions in it. This keeps one there. It also
//! keeps the chosen USB ports attached, which a restart of Windows and every replug undo.
//!
//! Each runs under `cdeck keep`, so that it ends with this process.

use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use super::Kept;
use crate::model::cli::{self, CliError, Outcome};
use crate::model::paths::Home;

const LOOK: Duration = Duration::from_secs(5);
/// Before one that ended is started again: `wsl --shutdown` has its time to be of use.
const PAUSE: Duration = Duration::from_secs(30);

/// What is kept running: the distribution first, then a line for each port.
pub fn commands(kept: &Kept) -> Vec<Vec<String>> {
    let own = |words: &[&str]| words.iter().map(|w| (*w).to_owned()).collect::<Vec<_>>();
    let name = kept.distribution.as_str();
    let mut all = vec![own(&["wsl", "-d", name, "--exec", "sleep", "infinity"])];
    all.extend(kept.usb.iter().map(|port| {
        // `--unplugged`: the port may be empty now and get its device later.
        own(&[
            "usbipd",
            "attach",
            &format!("--wsl={name}"),
            "--auto-attach",
            "--unplugged",
            &format!("--busid={port}"),
        ])
    }));
    all
}

pub(super) struct Line {
    program: PathBuf,
    /// What comes between the program and the command (`keep --`).
    before: &'static [&'static str],
    command: Vec<String>,
    child: Option<Child>,
    next: Instant,
}

impl Line {
    pub fn new(
        program: PathBuf,
        before: &'static [&'static str],
        command: Vec<String>,
        next: Instant,
    ) -> Self {
        Self {
            program,
            before,
            command,
            child: None,
            next,
        }
    }

    /// Start it when it does not run and its pause is over. Whether it was started.
    pub fn tend(&mut self, now: Instant) -> bool {
        if let Some(child) = &mut self.child {
            match child.try_wait() {
                Ok(None) => return false,
                ended => {
                    tracing::warn!(command = ?self.command, ?ended, "ended, and is started again");
                    self.child = None;
                    self.next = now + PAUSE;
                }
            }
        }
        if now < self.next {
            return false;
        }
        let begun = Command::new(&self.program)
            .args(self.before)
            .args(&self.command)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        match begun {
            Ok(child) => {
                self.child = Some(child);
                true
            }
            Err(error) => {
                tracing::warn!(command = ?self.command, %error, "did not start");
                self.next = now + PAUSE;
                false
            }
        }
    }
}

pub fn run(home: &Home) -> Outcome {
    let Some(kept) = Kept::read(home) else {
        return Err(CliError::usage("No distribution is set up to be kept up.")
            .with_hint("cdeck setup wsl"));
    };
    let program = std::env::current_exe().map_err(|e| CliError::internal(e.to_string()))?;
    cli::info(&format!("Keeping {} up.", kept.distribution));
    let start = Instant::now();
    let mut lines: Vec<Line> = commands(&kept)
        .into_iter()
        .enumerate()
        // A port is attached to a distribution that runs.
        .map(|(n, command)| {
            let next = if n == 0 { start } else { start + LOOK * 2 };
            Line::new(program.clone(), &["keep", "--"], command, next)
        })
        .collect();
    loop {
        for line in &mut lines {
            line.tend(Instant::now());
        }
        std::thread::sleep(LOOK);
    }
}
