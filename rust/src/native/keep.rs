//! `cdeck keep`: the parent of every command and server a session starts. It holds a pipe from
//! the session's worker; when that pipe closes, for whatever reason, everything the command
//! started is ended. So nothing outlives its session and no list of orphans is kept.
//!
//! Its standard output is the command's (both streams, straight into a pile). On its own
//! standard error it says one line, `exit <code>`, when the command ends; it stays while
//! something the command left behind still runs.
//!
//! With `--alone` it first waits until no other heavy command runs on this machine ([`super::heavy`]),
//! and says so in the output.
//!
//! With `--talk` the pipe is also the command's input, and its errors are kept apart from its
//! output: a program that is spoken to, such as another harness.

use std::ffi::OsString;
use std::fs::File;
use std::io::{Read as _, Write as _};
use std::path::Path;
use std::process::{Child, ChildStdin, ExitCode, Stdio};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

/// How long what is asked to end may take before it is made to.
const GRACE: Duration = Duration::from_secs(2);
/// How often it is looked whether something the command left behind still runs.
const LOOK: Duration = Duration::from_millis(500);

/// `keep [--alone <lock>] [--from <file> | --talk] -- <program> <argument>...`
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

/// What the end of the pipe has to end.
#[derive(Default)]
struct Kept {
    leader: Option<u32>,
    stdin: Option<ChildStdin>,
    /// What came before the command was there to hear it.
    early: Vec<u8>,
}

impl Kept {
    /// The command is there: it hears first what came while it was started.
    fn begin(&mut self, child: &mut Child) {
        self.leader = Some(child.id());
        self.stdin = child.stdin.take();
        let early = std::mem::take(&mut self.early);
        self.hand_on(&early);
    }

    fn hand_on(&mut self, piece: &[u8]) {
        if self.leader.is_none() {
            self.early.extend_from_slice(piece);
            return;
        }
        // One that does not listen any more is ended by the end of this input all the same.
        if let Some(to) = &mut self.stdin
            && to.write_all(piece).is_err()
        {
            self.stdin = None;
        }
    }
}

fn keep(args: &[OsString]) -> std::io::Result<()> {
    let bad = |why: &str| std::io::Error::new(std::io::ErrorKind::InvalidInput, why.to_owned());
    let (alone, args) = match args {
        [flag, lock, rest @ ..] if flag == "--alone" => (Some(Path::new(lock)), rest),
        all => (None, all),
    };
    let (stdin, talks, command) = match args {
        [flag, file, dashes, command @ ..] if flag == "--from" && dashes == "--" => {
            (Stdio::from(File::open(file)?), false, command)
        }
        [flag, dashes, command @ ..] if flag == "--talk" && dashes == "--" => {
            (Stdio::piped(), true, command)
        }
        [dashes, command @ ..] if dashes == "--" => (Stdio::null(), false, command),
        _ => {
            return Err(bad(
                "usage: keep [--alone <lock>] [--from <file> | --talk] -- <command>",
            ));
        }
    };
    let (program, rest) = command.split_first().ok_or_else(|| bad("no command"))?;
    let kept = Arc::new(Mutex::new(Kept::default()));
    watch(Arc::clone(&kept));
    // Held until everything the command left behind has ended.
    let _turn = alone.map(my_turn).transpose()?;
    let mut child = crate::native::shell_env::command(program, rest);
    child.stdin(stdin);
    if !talks {
        child.stderr(Stdio::from(same_output()?));
    }
    group::own(&mut child);
    let (mut child, leader) = {
        // The end of the pipe waits until there is something to end.
        let mut kept = kept.lock().unwrap_or_else(PoisonError::into_inner);
        let mut child = child.spawn()?;
        kept.begin(&mut child);
        let leader = child.id();
        (child, leader)
    };
    let status = child.wait()?;
    say(&format!("exit {}", group::code(status)));
    while group::lives(leader) {
        std::thread::sleep(LOOK);
    }
    Ok(())
}

/// Wait for this command's turn on the machine.
fn my_turn(lock: &Path) -> std::io::Result<File> {
    let folder = std::env::current_dir().unwrap_or_default();
    let name = folder.file_name().unwrap_or_default().to_string_lossy();
    super::heavy::turn(lock, &name, |other| {
        let whose = if other.is_empty() {
            String::new()
        } else {
            format!(" in {other}")
        };
        let _ = writeln!(
            std::io::stdout(),
            "[cdeck: another heavy command runs on this machine{whose}; this one starts when it has ended]"
        );
    })
}

/// Pass on what comes, until the worker is gone or wants this ended.
fn watch(kept: Arc<Mutex<Kept>>) {
    std::thread::spawn(move || {
        let held = || kept.lock().unwrap_or_else(PoisonError::into_inner);
        let mut piece = [0u8; 16 * 1024];
        while let Ok(n @ 1..) = std::io::stdin().read(&mut piece) {
            held().hand_on(piece.get(..n).unwrap_or_default());
        }
        let mut kept = held();
        kept.stdin = None;
        if let Some(leader) = kept.leader {
            group::end(leader, GRACE);
        }
        std::process::exit(0);
    });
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

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn what_is_said_before_the_command_is_there_reaches_it() {
        let mut kept = Kept::default();
        kept.hand_on(b"first, ");
        let mut cat = std::process::Command::new("cat");
        let mut child = cat
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        kept.begin(&mut child);
        kept.hand_on(b"then");
        kept.stdin = None;
        let heard = child.wait_with_output().unwrap().stdout;
        assert_eq!(String::from_utf8_lossy(&heard), "first, then");
    }
}
