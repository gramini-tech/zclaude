//! Running a program with a time limit and its output captured: the one runner for
//! every child cdeck starts and waits on (`security`, `launchctl`, `systemctl`,
//! `claude --version`, editors). Both pipes are drained on their own threads while
//! the child runs, so a child that writes more than a pipe buffer never blocks.

use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// What a finished (or killed) program left.
#[derive(Debug, Default)]
pub struct Ran {
    pub ok: bool,
    /// The exit code; `None` when the program was killed (by a signal, or for running past its limit).
    pub code: Option<i32>,
    pub timed_out: bool,
    pub stdout: String,
    pub stderr: String,
}

impl Ran {
    /// What to show a person: stderr when there is any, else stdout.
    #[must_use]
    pub fn text(&self) -> String {
        let text = if self.stderr.trim().is_empty() {
            &self.stdout
        } else {
            &self.stderr
        };
        text.trim().to_owned()
    }
}

fn drain(mut pipe: impl Read + Send + 'static) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = pipe.read_to_end(&mut bytes);
        bytes
    })
}

/// End the child; when it leads a process group of its own, the group (what it started goes too).
#[cfg(unix)]
fn kill(child: &mut std::process::Child) {
    use nix::sys::signal::{Signal, kill as signal};
    use nix::unistd::Pid;
    // `-pid` names the group the child leads; a child in another group has none, and this is refused.
    let _ = signal(
        Pid::from_raw(-i32::try_from(child.id()).unwrap_or(i32::MAX)),
        Signal::SIGKILL,
    );
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(not(unix))]
fn kill(child: &mut std::process::Child) {
    let _ = child.kill();
    let _ = child.wait();
}

/// Run `command`, `input` on its stdin (none: no stdin); kill it when it outlives `limit`.
/// A command given its own process group (unix, `process_group(0)`) has that whole group
/// killed, so a grandchild holding the pipes does not hold the caller past the limit.
pub fn run(command: &mut Command, input: Option<&str>, limit: Duration) -> std::io::Result<Ran> {
    let raw = raw(command, input, limit)?;
    let text = |bytes: Vec<u8>| String::from_utf8_lossy(&bytes).into_owned();
    Ok(Ran {
        ok: raw.code == Some(0),
        code: raw.code,
        timed_out: raw.timed_out,
        stdout: text(raw.stdout),
        stderr: text(raw.stderr),
    })
}

/// What a command printed, byte for byte; `None` when it failed.
pub fn output(command: &mut Command, limit: Duration) -> std::io::Result<Option<Vec<u8>>> {
    let raw = raw(command, None, limit)?;
    Ok((raw.code == Some(0)).then_some(raw.stdout))
}

struct Raw {
    code: Option<i32>,
    timed_out: bool,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

fn raw(command: &mut Command, input: Option<&str>, limit: Duration) -> std::io::Result<Raw> {
    let mut child = command
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    if let (Some(text), Some(mut pipe)) = (input, child.stdin.take()) {
        // On its own thread: one that never reads it does not hold the caller past the limit.
        let text = text.to_owned();
        std::thread::spawn(move || pipe.write_all(text.as_bytes()));
    }
    let out = child.stdout.take().map(drain);
    let err = child.stderr.take().map(drain);
    let started = Instant::now();
    // Most programs here answer in milliseconds, so the first looks come quickly and then thin out: a
    // fixed 20 ms made each Keychain read cost three, and a listing of seven accounts 200 ms.
    let mut pause = Duration::from_micros(250);
    let (code, timed_out) = loop {
        match child.try_wait()? {
            Some(status) => break (status.code(), false),
            None if started.elapsed() >= limit => {
                kill(&mut child);
                break (None, true);
            }
            None => {
                std::thread::sleep(pause);
                pause = (pause * 3 / 2).min(Duration::from_millis(20));
            }
        }
    };
    let collect = |h: Option<std::thread::JoinHandle<Vec<u8>>>| {
        h.and_then(|h| h.join().ok()).unwrap_or_default()
    };
    Ok(Raw {
        code,
        timed_out,
        stdout: collect(out),
        stderr: collect(err),
    })
}

/// A string as one POSIX shell word: single-quoted, a quote inside written `'\''`. The one
/// shell quoting in the crate (the shims, the launch table, service command lines, scripts
/// run through `osascript`).
#[must_use]
pub fn sh_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

/// `work` on every item at once, the answers in the items' order. For a handful of things that each
/// wait on another program (a Keychain read per account), not for computing.
pub fn side_by_side<T: Send, R: Send>(items: Vec<T>, work: impl Fn(T) -> R + Sync) -> Vec<R> {
    let work = &work;
    std::thread::scope(|scope| {
        let running: Vec<_> = items
            .into_iter()
            .map(|item| scope.spawn(move || work(item)))
            .collect();
        running
            .into_iter()
            .map(|one| match one.join() {
                Ok(answer) => answer,
                Err(panic) => std::panic::resume_unwind(panic),
            })
            .collect()
    })
}

#[cfg(test)]
#[cfg(unix)]
mod tests {
    use super::*;

    #[test]
    fn side_by_side_keeps_the_order_and_waits_once_for_all() {
        let started = Instant::now();
        let answers = side_by_side(vec![3u64, 1, 2], |n| {
            std::thread::sleep(Duration::from_millis(60 + n * 20));
            n * 10
        });
        assert_eq!(answers, [30, 10, 20]);
        assert!(
            started.elapsed() < Duration::from_millis(200),
            "not one after another"
        );
    }

    /// A program that answers at once is not waited for in 20 ms steps.
    #[test]
    fn a_quick_program_is_seen_to_end_quickly() {
        let quickest = (0..5)
            .map(|_| {
                let started = Instant::now();
                let ran = run(&mut Command::new("true"), None, Duration::from_secs(5)).unwrap();
                assert!(ran.ok);
                started.elapsed()
            })
            .min()
            .unwrap();
        assert!(quickest < Duration::from_millis(18), "{quickest:?}");
    }

    #[test]
    fn output_is_captured_and_a_slow_program_is_killed() {
        let ran = run(
            Command::new("sh").args(["-c", "echo out; echo err >&2; exit 3"]),
            None,
            Duration::from_secs(5),
        )
        .unwrap();
        assert!(!ran.ok && !ran.timed_out);
        assert_eq!(ran.code, Some(3));
        assert_eq!((ran.stdout.trim(), ran.stderr.trim()), ("out", "err"));
        let slow = run(
            Command::new("sleep").arg("5"),
            None,
            Duration::from_millis(100),
        )
        .unwrap();
        assert!(slow.timed_out && !slow.ok && slow.code.is_none());
        assert!(
            run(
                &mut Command::new("/nonexistent/program"),
                None,
                Duration::from_secs(1)
            )
            .is_err()
        );
    }

    #[test]
    fn stdin_is_fed_and_output_past_a_pipe_buffer_does_not_block() {
        let echoed = run(
            &mut Command::new("cat"),
            Some("hello"),
            Duration::from_secs(5),
        )
        .unwrap();
        assert_eq!(echoed.stdout, "hello");
        let big = run(
            Command::new("sh").args(["-c", "head -c 200000 /dev/zero | tr '\\0' x"]),
            None,
            Duration::from_secs(5),
        )
        .unwrap();
        assert!(big.ok && !big.timed_out);
        assert_eq!(big.stdout.len(), 200_000);
    }

    #[test]
    fn a_quoted_word_reaches_sh_unchanged() {
        for word in [
            "plain",
            "",
            "it's",
            "a b",
            "$HOME `x` \\ \"q\"",
            "'''",
            "new\nline",
        ] {
            let out = std::process::Command::new("/bin/sh")
                .arg("-c")
                .arg(format!("printf %s {}", sh_quote(word)))
                .output()
                .unwrap();
            assert_eq!(String::from_utf8(out.stdout).unwrap(), word, "{word:?}");
        }
    }
}
