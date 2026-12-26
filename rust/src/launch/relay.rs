//! Moving an editor session to a new account without reloading anything
//! (handover.js).
//!
//! A Claude Code panel runs one claude process per session, started through
//! the wrapper, so a process keeps the account it started on. Claude Code's own
//! way of moving a session is to end the process at the next turn boundary: the
//! panel closes the channel without an error, and the next message starts a
//! fresh process that resumes the session. This does the same from outside. The
//! wrapper relays claude's stdin and stdout instead of handing them over, reads
//! only the type at the start of each line (a `user` line starts a turn, a
//! `result` line ends one), and when the account this session should be on
//! changes, waits for a turn boundary and a quiet moment, then closes claude's
//! stdin. claude ends cleanly and the panel's next message starts it again on
//! the new account with the same transcript.
//!
//! Nothing here reads a message's content. What is said to the session from elsewhere goes in the
//! same way, between two lines of the editor's ([`Line`]).

use std::io::{Read as _, Write as _};
use std::process::{Child, ChildStdin};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

const POLL: Duration = Duration::from_secs(2);
const QUIET: Duration = Duration::from_secs(3);
const GRACE: Duration = Duration::from_secs(10);
const STEP: Duration = Duration::from_millis(100);
const HEAD: usize = 64;

use crate::harness::Place;
use crate::harness::seat::{Dialog, Hands, Input};

/// The question the relay asks every poll: should this session now be on another account?
pub type Wanted = Box<dyn FnMut() -> bool + Send>;

/// `{"type":"user"` at the start of a line: the type, if the line starts that way.
fn leading_type(line: &str) -> Option<&str> {
    let rest = line
        .strip_prefix('{')?
        .trim_start()
        .strip_prefix("\"type\"")?;
    let rest = rest
        .trim_start()
        .strip_prefix(':')?
        .trim_start()
        .strip_prefix('"')?;
    let end = rest.find(|c: char| !(c.is_ascii_lowercase() || c == '_'))?;
    let (name, tail) = rest.split_at(end);
    (tail.starts_with('"') && !name.is_empty()).then_some(name)
}

/// Splits a byte stream into lines and reports each line's leading type. Lines
/// can be megabytes (a pasted file), so only the head is matched, and a partial
/// line is held only until its newline arrives.
#[derive(Debug)]
pub struct LineTypes {
    head: String,
    at_line_start: bool,
}

impl Default for LineTypes {
    fn default() -> Self {
        Self {
            head: String::new(),
            at_line_start: true,
        }
    }
}

impl LineTypes {
    pub fn feed(&mut self, chunk: &[u8], mut on_type: impl FnMut(&str)) {
        let text = String::from_utf8_lossy(chunk);
        let mut rest: &str = &text;
        while let Some(newline) = rest.find('\n') {
            let (line, after) = rest.split_at(newline);
            if self.at_line_start || !self.head.is_empty() {
                let take: String = line.chars().take(HEAD).collect();
                if let Some(kind) = leading_type(&format!("{}{take}", self.head)) {
                    on_type(kind);
                }
            }
            self.head.clear();
            self.at_line_start = true;
            rest = after.get(1..).unwrap_or_default();
        }
        if rest.is_empty() || self.head.chars().count() >= HEAD {
            return;
        }
        let room = HEAD - self.head.chars().count();
        self.head.extend(rest.chars().take(room));
        self.at_line_start = false;
    }
}

#[derive(Default)]
struct State {
    busy: AtomicBool,
    handing: AtomicBool,
    /// The editor has written half a line. Changed only by who holds claude's input.
    in_line: AtomicBool,
    last_output: Mutex<Option<Instant>>,
}

impl State {
    fn quiet(&self) -> bool {
        let last = *self
            .last_output
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        last.is_none_or(|at| at.elapsed() >= QUIET)
    }
}

type SharedStdin = Arc<Mutex<Option<ChildStdin>>>;

/// claude's input, for whoever speaks to it from elsewhere.
struct Line {
    state: Arc<State>,
    stdin: SharedStdin,
}

/// How long the rest of a line of the editor's may take.
const REST: Duration = Duration::from_secs(2);

impl Hands for Line {
    fn place(&self) -> Place {
        Place::Editor
    }

    fn input(&self) -> Input {
        let is_open = self
            .stdin
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_some();
        if is_open && !self.state.handing.load(Ordering::Relaxed) {
            Input::Free
        } else {
            Input::Away
        }
    }

    fn tell(&self, words: &str) -> bool {
        let by = Instant::now() + REST;
        while Instant::now() < by {
            let mut guard = self.stdin.lock().unwrap_or_else(PoisonError::into_inner);
            let Some(pipe) = guard.as_mut() else {
                return false;
            };
            if !self.state.in_line.load(Ordering::Relaxed) {
                self.state.busy.store(true, Ordering::Relaxed);
                return pipe
                    .write_all(format!("{words}\n").as_bytes())
                    .and_then(|()| pipe.flush())
                    .is_ok();
            }
            drop(guard);
            std::thread::sleep(Duration::from_millis(10));
        }
        false
    }

    fn press(&self, _: &'static [u8]) {}

    fn settle(&self, _: &Dialog, _: &'static [u8]) -> bool {
        false
    }
}

/// Start relaying. `child` was spawned with stdin and stdout piped; the threads
/// end with the process (`exited`). Answers the way to speak to it.
pub fn start(child: &mut Child, wanted: Wanted, exited: &Arc<AtomicBool>) -> Arc<dyn Hands> {
    let state = Arc::new(State::default());
    let stdin: SharedStdin = Arc::new(Mutex::new(child.stdin.take()));
    if let Some(stdout) = child.stdout.take() {
        let state = Arc::clone(&state);
        std::thread::spawn(move || pump_output(stdout, &state));
    }
    {
        let (state, stdin) = (Arc::clone(&state), Arc::clone(&stdin));
        std::thread::spawn(move || pump_input(&state, &stdin));
    }
    let line = Arc::new(Line {
        state: Arc::clone(&state),
        stdin: Arc::clone(&stdin),
    });
    let (exited, pid) = (Arc::clone(exited), child.id());
    std::thread::spawn(move || monitor(wanted, &state, &stdin, &exited, pid));
    line
}

fn pump_input(state: &State, stdin: &SharedStdin) {
    let mut types = LineTypes::default();
    let mut buffer = vec![0u8; 64 * 1024];
    let mut input = std::io::stdin().lock();
    loop {
        let n = match input.read(&mut buffer) {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        let chunk = buffer.get(..n).unwrap_or_default();
        if state.handing.load(Ordering::Relaxed) {
            // The panel wrote after the hand-over began. claude's stdin is closed,
            // so this cannot reach it; the panel sees the session end with no
            // answer and offers the prompt again, now on the new account.
            tracing::warn!("input arrived after the hand-over began; the panel resends it");
            continue;
        }
        types.feed(chunk, |kind| {
            if kind == "user" {
                state.busy.store(true, Ordering::Relaxed);
            }
        });
        let mut guard = stdin.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(pipe) = guard.as_mut() else {
            tracing::warn!("input arrived as the hand-over began; the panel resends it");
            continue;
        };
        state
            .in_line
            .store(!chunk.ends_with(b"\n"), Ordering::Relaxed);
        if pipe.write_all(chunk).and_then(|()| pipe.flush()).is_err() {
            tracing::debug!("claude's stdin closed");
            break;
        }
    }
    *stdin.lock().unwrap_or_else(PoisonError::into_inner) = None;
}

fn pump_output(mut stdout: impl std::io::Read, state: &State) {
    let mut types = LineTypes::default();
    let mut buffer = vec![0u8; 64 * 1024];
    let mut out = std::io::stdout().lock();
    loop {
        let n = match stdout.read(&mut buffer) {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        let chunk = buffer.get(..n).unwrap_or_default();
        *state
            .last_output
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(Instant::now());
        types.feed(chunk, |kind| {
            if kind == "result" {
                state.busy.store(false, Ordering::Relaxed);
            }
        });
        if out.write_all(chunk).and_then(|()| out.flush()).is_err() {
            break;
        }
    }
}

fn sleep_unless_exited(total: Duration, exited: &AtomicBool) {
    let mut slept = Duration::ZERO;
    while slept < total && !exited.load(Ordering::Relaxed) {
        std::thread::sleep(STEP);
        slept += STEP;
    }
}

fn monitor(
    mut wanted: Wanted,
    state: &State,
    stdin: &SharedStdin,
    exited: &Arc<AtomicBool>,
    pid: u32,
) {
    while !exited.load(Ordering::Relaxed) {
        sleep_unless_exited(POLL, exited);
        if exited.load(Ordering::Relaxed) || state.busy.load(Ordering::Relaxed) || !state.quiet() {
            continue;
        }
        if !wanted() {
            continue;
        }
        {
            // Under the lock the input pump writes with: it marks a turn busy before it takes
            // the lock, so a message written before this point is seen here, and one read
            // after it finds `handing` set and is never half delivered.
            let mut pipe = stdin.lock().unwrap_or_else(PoisonError::into_inner);
            if state.busy.load(Ordering::SeqCst) {
                continue;
            }
            state.handing.store(true, Ordering::SeqCst);
            *pipe = None;
        }
        tracing::info!(
            pid,
            "session idle on the wrong account; ended it at the turn boundary"
        );
        sleep_unless_exited(GRACE, exited);
        if !exited.load(Ordering::Relaxed) {
            end_process(pid);
        }
        return;
    }
}

/// Ask the process to end (SIGTERM; Windows has no such signal, so `taskkill` without `/F`).
fn end_process(pid: u32) {
    #[cfg(unix)]
    if let Ok(pid) = i32::try_from(pid) {
        let _ = nix::sys::signal::kill(
            nix::unistd::Pid::from_raw(pid),
            nix::sys::signal::Signal::SIGTERM,
        );
    }
    #[cfg(not(unix))]
    {
        let _ = std::process::Command::new("taskkill")
            .args(["/PID", &pid.to_string()])
            .output();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn types_of(chunks: &[&str]) -> Vec<String> {
        let mut scanner = LineTypes::default();
        let mut seen = Vec::new();
        for chunk in chunks {
            scanner.feed(chunk.as_bytes(), |kind| seen.push(kind.to_owned()));
        }
        seen
    }

    #[test]
    fn reads_only_the_type_at_the_start_of_a_line() {
        let seen = types_of(&[
            "{\"type\":\"user\",\"message\":1}\n{ \"type\" : \"result\" }\nnot json\n{\"id\":1,\"type\":\"user\"}\n",
        ]);
        assert_eq!(seen, ["user", "result"]);
    }

    #[test]
    fn a_line_split_across_chunks_is_still_read_once() {
        assert_eq!(types_of(&["{\"ty", "pe\":\"res", "ult\"}\n"]), ["result"]);
        assert_eq!(
            types_of(&[
                "{\"type\":\"user\"",
                ",\"x\":1}",
                "\n{\"type\":\"result\"}\n"
            ]),
            ["user", "result"]
        );
    }

    #[test]
    fn a_huge_line_is_matched_by_its_head_and_costs_nothing_more() {
        let long = format!(
            "{{\"type\":\"user\",\"text\":\"{}\"}}\n",
            "x".repeat(5_000_000)
        );
        let (first, second) = long.split_at(1000);
        assert_eq!(types_of(&[first, second]), ["user"]);
    }

    #[test]
    fn a_name_without_its_closing_quote_is_not_a_type() {
        assert_eq!(leading_type("{\"type\":\"user"), None);
        assert_eq!(leading_type("{\"type\":\"\"}"), None);
        assert_eq!(leading_type("{\"type\":\"a_b\"}"), Some("a_b"));
    }
}
