//! Running a program with a time limit and its output captured: the one runner for
//! every child cdeck starts and waits on (`security`, `launchctl`, `systemctl`,
//! `claude --version`, editors). Both pipes are drained on their own threads while
//! the child runs, so a child that writes more than a pipe buffer never blocks.
//! [`run`] holds its thread meanwhile and is for commands of the person's; a session, which
//! has other things to do, uses [`awaited`].

use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWriteExt as _};

use super::pool;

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

/// End what a child started, where it leads a process group of its own.
#[cfg(unix)]
fn kill_group(leader: u32) {
    use nix::sys::signal::{Signal, kill as signal};
    use nix::unistd::Pid;
    // `-pid` names the group the child leads; a child in another group has none, and this is refused.
    let _ = signal(
        Pid::from_raw(-i32::try_from(leader).unwrap_or(i32::MAX)),
        Signal::SIGKILL,
    );
}

#[cfg(not(unix))]
const fn kill_group(_: u32) {}

/// End the child, and its group with it.
fn kill(child: &mut std::process::Child) {
    kill_group(child.id());
    let _ = child.kill();
    let _ = child.wait();
}

/// Run `command`, `input` on its stdin (none: no stdin); kill it when it outlives `limit`.
/// A command given its own process group (unix, `process_group(0)`) has that whole group
/// killed, so a grandchild holding the pipes does not hold the caller past the limit.
pub fn run(command: &mut Command, input: Option<&str>, limit: Duration) -> std::io::Result<Ran> {
    pool::holds_its_thread();
    raw(command, input, limit).map(Ran::from)
}

/// [`run`], and nothing waits but the caller: no thread is held. A caller that is dropped takes the
/// program and its group along. One that ended and left something behind that holds its output is
/// waited for until `limit`, and counts as ended.
pub async fn awaited(
    command: Command,
    input: Option<String>,
    limit: Duration,
) -> std::io::Result<Ran> {
    let mut command = tokio::process::Command::from(command);
    command
        .stdin(input.as_ref().map_or_else(Stdio::null, |_| Stdio::piped()))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut child = command.spawn()?;
    let mut group = Group(child.id());
    if let (Some(text), Some(mut pipe)) = (input, child.stdin.take()) {
        // Beside the rest: one that never reads it does not hold the caller past the limit.
        tokio::spawn(async move { pipe.write_all(text.as_bytes()).await });
    }
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    let (out, err) = (child.stdout.take(), child.stderr.take());
    let all = async {
        let (status, (), ()) =
            tokio::join!(child.wait(), fill(out, &mut stdout), fill(err, &mut stderr));
        status
    };
    let ended = match tokio::time::timeout(limit, all).await {
        Ok(status) => Some(status?),
        Err(_) => child.try_wait()?,
    };
    if ended.is_some() {
        group.0 = None;
    }
    Ok(Ran::from(Raw {
        code: ended.and_then(|status| status.code()),
        timed_out: ended.is_none(),
        stdout,
        stderr,
    }))
}

/// All that comes out of a pipe, kept as it comes.
async fn fill(pipe: Option<impl AsyncRead + Unpin>, bytes: &mut Vec<u8>) {
    let Some(mut pipe) = pipe else { return };
    while let Ok(1..) = pipe.read_buf(bytes).await {}
}

/// Ends a process group when it goes.
struct Group(Option<u32>);

impl Drop for Group {
    fn drop(&mut self) {
        if let Some(leader) = self.0 {
            kill_group(leader);
        }
    }
}

/// What a command printed, byte for byte; `None` when it failed.
pub fn output(command: &mut Command, limit: Duration) -> std::io::Result<Option<Vec<u8>>> {
    pool::holds_its_thread();
    let raw = raw(command, None, limit)?;
    Ok((raw.code == Some(0)).then_some(raw.stdout))
}

struct Raw {
    code: Option<i32>,
    timed_out: bool,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

impl From<Raw> for Ran {
    fn from(raw: Raw) -> Self {
        let text = |bytes: Vec<u8>| String::from_utf8_lossy(&bytes).into_owned();
        Self {
            ok: raw.code == Some(0),
            code: raw.code,
            timed_out: raw.timed_out,
            stdout: text(raw.stdout),
            stderr: text(raw.stderr),
        }
    }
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
    pool::holds_its_thread();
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

    fn sh(script: &str) -> Command {
        use std::os::unix::process::CommandExt as _;
        let mut command = Command::new("sh");
        command.args(["-c", script]).process_group(0);
        command
    }

    const SOON: Duration = Duration::from_millis(300);

    #[tokio::test]
    async fn an_awaited_program_says_what_it_printed_and_a_slow_one_is_killed_with_what_it_started()
    {
        let long = Duration::from_secs(5);
        let ran = awaited(sh("cat; echo err >&2; exit 3"), Some("in".into()), long);
        let ran = ran.await.unwrap();
        assert_eq!(
            (ran.code, &*ran.stdout, &*ran.stderr),
            (Some(3), "in", "err\n")
        );
        let much = sh("head -c 200000 /dev/zero | tr '\\0' x");
        assert_eq!(
            awaited(much, None, long).await.unwrap().stdout.len(),
            200_000
        );
        assert!(
            awaited(Command::new("/nonexistent"), None, long)
                .await
                .is_err()
        );

        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("alive");
        let beat = format!("while :; do echo x >> {}; sleep 0.02; done", file.display());
        let slow = awaited(sh(&format!("echo first; {beat} & {beat}")), None, SOON);
        let slow = slow.await.unwrap();
        assert!(slow.timed_out && slow.code.is_none() && slow.stdout == "first\n");
        let size = || std::fs::metadata(&file).unwrap().len();
        let still = size();
        tokio::time::sleep(SOON).await;
        assert_eq!(size(), still, "its child went too");
        // So it is when nobody waits any more.
        let left = tokio::time::timeout(SOON, awaited(sh(&beat), None, long));
        assert!(left.await.is_err() && size() > still);
        let still = size();
        tokio::time::sleep(SOON).await;
        assert_eq!(size(), still);
    }

    #[tokio::test]
    async fn a_program_that_leaves_something_behind_has_ended_all_the_same() {
        let ran = awaited(sh("echo done; sleep 2 &"), None, SOON)
            .await
            .unwrap();
        assert!(
            ran.ok && !ran.timed_out && ran.stdout == "done\n",
            "{ran:?}"
        );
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
