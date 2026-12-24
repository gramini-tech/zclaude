//! `cdeck keep`: the parent of every command and server a session starts. It holds a pipe from
//! the session's worker; when that pipe closes, for whatever reason, everything the command
//! started is ended. So nothing outlives its session and no list of orphans is kept.
//!
//! Its standard output is the command's (both streams, straight into a pile). On its own
//! standard error it says one line, `exit <code>`, when the command ends; it stays while
//! something the command left behind still runs.
//!
//! With `--talk` the pipe is also the command's input, and its errors are kept apart from its
//! output: a program that is spoken to, such as another harness.

use std::ffi::OsString;
use std::fs::File;
use std::io::{Read as _, Write as _};
use std::process::{Command, ExitCode, Stdio};
use std::time::Duration;

/// How long what is asked to end may take before it is made to.
const GRACE: Duration = Duration::from_secs(2);
/// How often it is looked whether something the command left behind still runs.
const LOOK: Duration = Duration::from_millis(500);

/// `keep [--from <file> | --talk] -- <program> <argument>...`
pub fn main(args: &[OsString]) -> ExitCode {
    match keep(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            say(&format!("failed {error}"));
            ExitCode::FAILURE
        }
    }
}

fn say(line: &str) {
    let mut err = std::io::stderr();
    let _ = writeln!(err, "{line}");
    let _ = err.flush();
}

fn keep(args: &[OsString]) -> std::io::Result<()> {
    let bad = |why: &str| std::io::Error::new(std::io::ErrorKind::InvalidInput, why.to_owned());
    let (stdin, talks, command) = match args {
        [flag, file, dashes, command @ ..] if flag == "--from" && dashes == "--" => {
            (Stdio::from(File::open(file)?), false, command)
        }
        [flag, dashes, command @ ..] if flag == "--talk" && dashes == "--" => {
            (Stdio::piped(), true, command)
        }
        [dashes, command @ ..] if dashes == "--" => (Stdio::null(), false, command),
        _ => return Err(bad("usage: keep [--from <file> | --talk] -- <command>")),
    };
    let (program, rest) = command.split_first().ok_or_else(|| bad("no command"))?;
    let mut child = Command::new(program);
    child.args(rest).stdin(stdin);
    if !talks {
        child.stderr(Stdio::from(same_output()?));
    }
    group::own(&mut child);
    let mut child = child.spawn()?;
    let leader = child.id();
    let mut to_child = child.stdin.take();
    // The worker is gone, or wants this ended.
    std::thread::spawn(move || {
        let mut piece = [0u8; 16 * 1024];
        while let Ok(n @ 1..) = std::io::stdin().read(&mut piece) {
            // One that does not listen any more is ended by the end of this input all the same.
            if let Some(to) = &mut to_child
                && to.write_all(piece.get(..n).unwrap_or_default()).is_err()
            {
                to_child = None;
            }
        }
        drop(to_child);
        group::end(leader, GRACE);
        std::process::exit(0);
    });
    let status = child.wait()?;
    say(&format!("exit {}", group::code(status)));
    while group::lives(leader) {
        std::thread::sleep(LOOK);
    }
    Ok(())
}

/// This process's standard output once more, for the command's errors.
#[cfg(unix)]
fn same_output() -> std::io::Result<File> {
    use std::os::fd::AsFd as _;
    Ok(File::from(std::io::stdout().as_fd().try_clone_to_owned()?))
}

#[cfg(windows)]
fn same_output() -> std::io::Result<File> {
    use std::os::windows::io::AsHandle as _;
    Ok(File::from(
        std::io::stdout().as_handle().try_clone_to_owned()?,
    ))
}

/// A command and all that it starts.
#[cfg(unix)]
pub(crate) mod group {
    use std::os::unix::process::{CommandExt as _, ExitStatusExt as _};
    use std::process::{Command, ExitStatus};
    use std::time::{Duration, Instant};

    use nix::sys::signal::{Signal, killpg};
    use nix::unistd::Pid;

    pub fn own(command: &mut Command) {
        command.process_group(0);
    }

    fn id(leader: u32) -> Option<Pid> {
        // 0 and 1 would be this process's own group and everything.
        i32::try_from(leader)
            .ok()
            .filter(|n| *n > 1)
            .map(Pid::from_raw)
    }

    pub fn lives(leader: u32) -> bool {
        id(leader).is_some_and(|group| killpg(group, None).is_ok())
    }

    pub fn end(leader: u32, grace: Duration) {
        let Some(group) = id(leader) else { return };
        let _ = killpg(group, Signal::SIGTERM);
        let start = Instant::now();
        while lives(leader) && start.elapsed() < grace {
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = killpg(group, Signal::SIGKILL);
    }

    /// As a shell counts it: a signal is 128 and its number.
    pub fn code(status: ExitStatus) -> i32 {
        status
            .code()
            .or_else(|| status.signal().map(|n| 128 + n))
            .unwrap_or(-1)
    }
}

#[cfg(windows)]
pub(crate) mod group {
    use std::process::{Command, ExitStatus, Stdio};
    use std::time::Duration;

    pub fn own(command: &mut Command) {
        use std::os::windows::process::CommandExt as _;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        command.creation_flags(CREATE_NEW_PROCESS_GROUP);
    }

    /// What a command leaves behind cannot be told from its number here, so nothing waits for it.
    pub fn lives(_: u32) -> bool {
        false
    }

    pub fn end(leader: u32, _: Duration) {
        let _ = Command::new("taskkill")
            .args(["/T", "/F", "/PID", &leader.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }

    pub fn code(status: ExitStatus) -> i32 {
        status.code().unwrap_or(-1)
    }
}
