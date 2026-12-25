//! `shell`: run a command. Its output goes from the command straight into a pile; what is read
//! here is only the part that is shown. Whatever a command starts ends with the session.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::{BufRead as _, BufReader};
use std::path::{Path, PathBuf};
use std::process::{ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{Value, json};

use super::{Cx, Done, Tool, Touch};
use crate::native::command::{only_answers, only_reads};
use crate::native::fence;
use crate::native::gate::act::Act;
use crate::native::heavy;
use crate::native::shell_env;
use crate::session::block::Block;
use crate::session::event::RunEnd;
use crate::session::ids::PileId;
use crate::session::pile::Piles;

/// Shown of a command's output: the start says what ran, the end how it went.
const HEAD: usize = 2 * 1024;
const TAIL: usize = 6 * 1024;
/// Output no longer than this is shown whole.
pub const WHOLE: u64 = (HEAD + TAIL) as u64;
/// A pile that grows past this ends its command: a runaway one would fill the disk.
const PILE_MAX: u64 = 2 * 1024 * 1024 * 1024;
const SECONDS_DEFAULT: u64 = 120;
/// How long a stopped command gets before the call returns without it.
const STOP_WAIT: Duration = Duration::from_secs(4);

pub struct Shell;

#[derive(Debug, Default, Deserialize)]
struct Input {
    run: Option<String>,
    from: Option<Value>,
    seconds: Option<f64>,
    #[serde(default)]
    background: bool,
    job: Option<Value>,
    wait: Option<Value>,
    #[serde(default)]
    stop: bool,
    outside: Option<String>,
}

impl Tool for Shell {
    fn name(&self) -> &'static str {
        "shell"
    }

    fn about(&self) -> &'static str {
        "Run a command with bash in the project's folder. A failing part of a pipe fails the command. All output is kept under a number, such as #12; you are shown its start and end. `from` gives a kept output to the command as its input. A command that is still running after `seconds` (120 unless given) goes on in the background, and so does one started with `background`: you are told when it ends, so do not poll. `job` with `wait` waits up to that many seconds for one, with `stop` ends it. A command can write only in the project and the other folders you were told of; one that must write elsewhere says why in `outside`, and the user may be asked."
    }

    fn input(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "run": { "type": "string", "description": "The command" },
                "from": { "type": "string", "description": "A kept output, such as #12, as input" },
                "seconds": { "type": "number" },
                "background": { "type": "boolean" },
                "job": { "type": "string", "description": "A command in the background, such as #12" },
                "wait": { "type": "number", "description": "Seconds" },
                "stop": { "type": "boolean" },
                "outside": { "type": "string", "description": "Why it has to write outside the folders it may write in" }
            }
        })
    }

    fn touch(&self, input: &Value) -> Touch {
        if input.get("job").is_some() {
            Touch::Read
        } else {
            Touch::Run
        }
    }

    fn acts(&self, input: &Value, _: &Path) -> Vec<Act> {
        let input_of: Input = serde_json::from_value(input.clone()).unwrap_or_default();
        let Some(run) = input_of.run else {
            return vec![];
        };
        let mut act = Act::run(&run, input_of.outside);
        act = act.with(input, &[("background", "run_in_background")]);
        if let Some(seconds) = input_of.seconds {
            let limit = json!({ "ms": whole_seconds(seconds) * 1000 });
            act = act.with(&limit, &[("ms", "timeout")]);
        }
        vec![act]
    }

    fn with_command(&self, input: &Value, command: &str) -> Option<Value> {
        let mut input = input.clone();
        *input.get_mut("run")? = json!(command);
        Some(input)
    }

    fn run(&self, input: &Value, cx: &Cx) -> Done {
        let input: Input = match serde_json::from_value(input.clone()) {
            Ok(input) => input,
            Err(error) => return Done::failed(format!("{error}")),
        };
        if let Some(job) = &input.job {
            return on_job(&number(job), &input, cx);
        }
        let Some(run) = input.run.as_deref().filter(|r| !r.trim().is_empty()) else {
            return Done::failed("`run` is missing.");
        };
        let from = match input.from.as_ref().map(number) {
            None => None,
            Some(pile) => match cx.piles.path(&pile).filter(|p| p.is_file()) {
                Some(path) => Some(path),
                None => return Done::failed(format!("There is no output #{pile}.")),
            },
        };
        // What a command in the background changes is not known: other work goes on beside it.
        let before = (!input.background && !only_reads(run))
            .then(|| cx.undo.state(&cx.cwd, &cx.piles))
            .flatten();
        let start = std::time::SystemTime::now();
        let job = match cx.jobs.start(run, from, input.outside.is_none(), true, cx) {
            Ok(job) => job,
            Err(error) => return Done::failed(format!("The command did not start: {error}")),
        };
        if input.background {
            return Done {
                full: Some(job.pile.clone()),
                ..Done::ok(vec![
                    Block::text(format!("Running in the background as #{}.", job.pile)),
                    Block::Output {
                        pile: job.pile.clone(),
                        from: 0,
                        len: 0,
                        exit: None,
                    },
                ])
            };
        }
        let seconds = input.seconds.map_or(SECONDS_DEFAULT, whole_seconds);
        let mut done = follow(&job, Duration::from_secs(seconds), cx);
        if let Some(before) = before {
            done.touched = cx.undo.since(&before, &cx.cwd, &cx.piles);
        }
        cx.files.ran_since(start);
        done
    }
}

/// `"#12"`, `"12"` or 12.
fn number(value: &Value) -> PileId {
    let text = value
        .as_str()
        .map_or_else(|| value.to_string(), str::to_owned);
    PileId(text.trim().trim_start_matches('#').to_owned())
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // clamped to an hour
fn whole_seconds(seconds: f64) -> u64 {
    seconds.clamp(1.0, 3600.0).ceil() as u64
}

/// Run a command for the harness itself, beside whatever else runs: whether it ended with 0 within `limit`, and what it
/// printed. The model hears nothing of it, and nothing is kept of one that failed.
#[must_use]
pub fn quietly(run: &str, limit: Duration, cx: &Cx) -> (bool, String) {
    let job = match cx.jobs.start(run, None, true, false, cx) {
        Ok(job) => job,
        Err(error) => return (false, error.to_string()),
    };
    job.told.store(true, Ordering::SeqCst);
    job.wait(limit, cx);
    let end = job.end();
    if end.is_none() {
        job.stop();
        job.wait(STOP_WAIT, cx);
    }
    let len = cx.piles.len(&job.pile).unwrap_or(0);
    let output = excerpt(&cx.piles, &job.pile, len);
    let is_ok = end == Some(End::Exit(0));
    if !is_ok {
        cx.jobs.forget(&job.pile, &cx.piles);
    }
    (is_ok, output)
}

fn on_job(pile: &PileId, input: &Input, cx: &Cx) -> Done {
    let Some(job) = cx.jobs.get(pile) else {
        return Done::failed(format!("There is no command #{pile} in this session."));
    };
    if input.stop {
        job.stop();
        job.wait(STOP_WAIT, cx);
        return finished(&job, cx);
    }
    // `wait: true` is a wait of the usual length.
    let seconds = match &input.wait {
        None | Some(Value::Bool(false) | Value::Null) => 0,
        Some(n) => n.as_f64().map_or(SECONDS_DEFAULT, whole_seconds),
    };
    follow(&job, Duration::from_secs(seconds), cx)
}

/// Wait for a command, and end it when the turn is stopped.
fn follow(job: &Job, limit: Duration, cx: &Cx) -> Done {
    job.wait(limit, cx);
    if cx.cancel.is_cancelled() && job.end().is_none() {
        job.stop();
        job.wait(STOP_WAIT, cx);
        return Done {
            how: RunEnd::Stopped,
            ..finished(job, cx)
        };
    }
    finished(job, cx)
}

/// How a command stands: its output so far, and its end if it has one.
fn finished(job: &Job, cx: &Cx) -> Done {
    let end = job.end();
    if end.is_some() {
        job.told.store(true, Ordering::SeqCst);
    }
    let len = cx.piles.len(&job.pile).unwrap_or(0);
    let mut shown = Vec::new();
    let text = excerpt(&cx.piles, &job.pile, len);
    let was_hit = !matches!(end, None | Some(End::Exit(0)))
        && job.is_fenced
        && cx.gate.laws().fence.was_hit(&text);
    if !text.is_empty() {
        shown.push(Block::Code {
            text,
            lang: None,
            at: None,
        });
    }
    let (how, exit) = match end {
        None => {
            shown.push(Block::text(format!(
                "Still running as #{} after {} s. You are told when it ends.",
                job.pile,
                job.began.elapsed().as_secs()
            )));
            (RunEnd::Ok, None)
        }
        Some(End::Exit(0)) => (RunEnd::Ok, Some(0)),
        // The code is shown, and is no failure.
        Some(End::Exit(code)) if only_answers(&job.command, code) => (RunEnd::Ok, Some(code)),
        Some(End::Exit(code)) => (RunEnd::Failed { exit: Some(code) }, Some(code)),
        Some(End::Lost(why)) => {
            shown.push(Block::text(why));
            (RunEnd::Failed { exit: None }, None)
        }
    };
    if was_hit {
        shown.push(Block::text(
            "A write outside the folders that commands may write in is refused by the system. If the task needs it, say why in `outside`.",
        ));
    }
    shown.push(Block::Output {
        pile: job.pile.clone(),
        from: 0,
        len,
        exit,
    });
    Done {
        how,
        shown,
        full: Some(job.pile.clone()),
        touched: vec![],
    }
}

/// The start and the end of a pile, whole lines, with how much is left out between them.
fn excerpt(piles: &Piles, pile: &PileId, len: u64) -> String {
    let text = |from: u64, max: usize| {
        let bytes = piles.read(pile, from, max).unwrap_or_default();
        crate::model::logger::redact_shown(&clean(&String::from_utf8_lossy(&bytes)))
    };
    if len <= WHOLE {
        return text(0, HEAD + TAIL);
    }
    let head = text(0, HEAD);
    let tail = text(len - TAIL as u64, TAIL);
    let head = head
        .rfind('\n')
        .map_or(head.as_str(), |n| head.get(..=n).unwrap_or(&head));
    let tail = tail
        .find('\n')
        .map_or(tail.as_str(), |n| tail.get(n + 1..).unwrap_or(&tail));
    let head = head
        .get(..head.floor_char_boundary(HEAD))
        .unwrap_or_default()
        .trim_end_matches('\n');
    let left = len.saturating_sub((head.len() + tail.len()) as u64);
    format!("{head}\n[{left} bytes left out; all of it is #{pile}]\n{tail}")
}

/// Output as a reader sees it: without colour codes, and of a line that was redrawn (a progress
/// bar) only its last state.
fn clean(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let mut line = 0;
    while let Some(c) = chars.next() {
        match c {
            '\u{1b}' => match chars.next() {
                // CSI: up to its final letter.
                Some('[') => while chars.next().is_some_and(|c| !('@'..='~').contains(&c)) {},
                // OSC: up to BEL or ESC \.
                Some(']') => {
                    while let Some(c) = chars.next() {
                        if c == '\u{7}' || (c == '\u{1b}' && chars.next_if_eq(&'\\').is_some()) {
                            break;
                        }
                    }
                }
                _ => {}
            },
            '\r' if chars.peek().is_some_and(|c| *c != '\n') => out.truncate(line),
            '\r' => {}
            '\n' => {
                out.push('\n');
                line = out.len();
            }
            c => out.push(c),
        }
    }
    out
}

/// Who is the parent of a command.
#[derive(Debug, Clone)]
pub enum Keeper {
    /// This program as `cdeck keep`.
    Program(PathBuf),
    /// Nobody: a test's own process, which has no `keep`.
    #[cfg(test)]
    Here,
}

/// The variables commands run with, found once in the background: the daemon that started this
/// process may know nothing of the person's shell.
pub type ShellEnv = OnceLock<Vec<(OsString, OsString)>>;

/// The commands of one session.
pub struct Jobs {
    keeper: Keeper,
    env: Arc<ShellEnv>,
    all: Mutex<BTreeMap<PileId, Arc<Job>>>,
    /// Called whenever a command ends.
    ended: Arc<OnceLock<Box<dyn Fn() + Send + Sync>>>,
    /// Where commands reach the tools: a folder for their PATH, and an address.
    door: OnceLock<(PathBuf, String)>,
}

/// A command that ended while nobody waited for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ended {
    pub pile: PileId,
    /// How, in a sentence.
    pub how: String,
    /// The start and end of its output.
    pub output: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum End {
    Exit(i32),
    /// Its end was not seen.
    Lost(String),
}

#[derive(Debug)]
pub struct Job {
    pub pile: PileId,
    pub command: String,
    pub began: Instant,
    is_fenced: bool,
    /// Whether the model has been told how it ended.
    told: AtomicBool,
    /// Closing it ends the command and everything it started.
    hold: Mutex<Option<ChildStdin>>,
    end: Arc<(Mutex<Option<End>>, Condvar)>,
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Job {
    #[must_use]
    pub fn end(&self) -> Option<End> {
        locked(&self.end.0).clone()
    }

    pub fn stop(&self) {
        locked(&self.hold).take();
    }

    /// Until it ends, `limit` passes, or the turn is stopped.
    fn wait(&self, limit: Duration, cx: &Cx) {
        let until = Instant::now() + limit;
        let stopped = cx.cancel.is_cancelled();
        let mut end = locked(&self.end.0);
        while end.is_none() && Instant::now() < until {
            if cx.piles.len(&self.pile).is_ok_and(|len| len > PILE_MAX) {
                self.stop();
                *end = Some(End::Lost("It was ended: over 2 GB of output.".to_owned()));
                return;
            }
            // A stop asked for before this wait is what it waits for the effect of.
            if !stopped && cx.cancel.is_cancelled() {
                return;
            }
            let pause = until
                .saturating_duration_since(Instant::now())
                .min(Duration::from_millis(100));
            end = self
                .end
                .1
                .wait_timeout(end, pause)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }
}

impl Jobs {
    #[must_use]
    pub fn new(keeper: Keeper, env: Arc<ShellEnv>) -> Self {
        Self {
            keeper,
            env,
            all: Mutex::default(),
            ended: Arc::default(),
            door: OnceLock::new(),
        }
    }

    /// Let commands reach the tools: see [`crate::native::z`].
    pub fn give(&self, door: (PathBuf, String)) {
        let _ = self.door.set(door);
    }

    /// Have `ended` called whenever a command ends.
    pub fn on_end(&self, ended: impl Fn() + Send + Sync + 'static) {
        let _ = self.ended.set(Box::new(ended));
    }

    /// The commands whose end the model has not heard of; it has from here on.
    pub fn news(&self, piles: &Piles) -> Vec<Ended> {
        let jobs: Vec<Arc<Job>> = locked(&self.all).values().cloned().collect();
        let mut news = Vec::new();
        for job in jobs {
            let Some(end) = job.end() else { continue };
            if job.told.swap(true, Ordering::SeqCst) {
                continue;
            }
            let how = match end {
                End::Exit(code) => format!("exit code {code}"),
                End::Lost(why) => why,
            };
            let command: String = job
                .command
                .lines()
                .next()
                .unwrap_or_default()
                .chars()
                .take(120)
                .collect();
            let len = piles.len(&job.pile).unwrap_or(0);
            news.push(Ended {
                how: format!(
                    "The background command #{} (`{command}`) has ended: {how}.",
                    job.pile
                ),
                output: excerpt(piles, &job.pile, len),
                pile: job.pile.clone(),
            });
        }
        news
    }

    #[must_use]
    pub fn get(&self, pile: &PileId) -> Option<Arc<Job>> {
        locked(&self.all).get(pile).cloned()
    }

    /// As if a command that has ended had never been.
    fn forget(&self, pile: &PileId, piles: &Piles) {
        locked(&self.all).remove(pile);
        if let Some(path) = piles.path(pile) {
            let _ = std::fs::remove_file(path);
        }
    }

    /// Whether a command still runs.
    #[must_use]
    pub fn is_busy(&self) -> bool {
        locked(&self.all).values().any(|j| j.end().is_none())
    }

    fn start(
        &self,
        run: &str,
        from: Option<PathBuf>,
        is_fenced: bool,
        in_turn: bool,
        cx: &Cx,
    ) -> std::io::Result<Arc<Job>> {
        let (pile, output) = cx.piles.grow()?;
        let mut whole = vec![shell_env::bash().to_owned()];
        whole.extend(["-o", "pipefail", "-c", run].map(OsString::from));
        let laws = cx.gate.laws();
        let is_fenced = is_fenced && laws.fence.holds();
        if is_fenced {
            whole = laws.fence.around(whole);
        }
        let alone = (in_turn && heavy::is(&laws.places.root, run))
            .then(|| laws.places.home.join(heavy::FILE));
        let mut command = self.command(whole, from, alone);
        command
            .current_dir(&cx.cwd)
            .stdin(Stdio::piped())
            .stdout(output)
            .stderr(Stdio::piped());
        if let Some(env) = self.env.get() {
            command.env_clear().envs(env.iter().cloned());
        }
        if let Some((folder, at)) = self.door.get() {
            let theirs = self.env.get().map_or_else(
                || std::env::var_os("PATH"),
                |env| {
                    let path = env.iter().rev().find(|(name, _)| name == "PATH");
                    path.map(|(_, value)| value.clone())
                },
            );
            let theirs = theirs.unwrap_or_default();
            let all = std::iter::once(folder.clone()).chain(std::env::split_paths(&theirs));
            if let Ok(path) = std::env::join_paths(all) {
                command.env("PATH", path).env(crate::native::z::VAR, at);
            }
        }
        if is_fenced {
            command.env(fence::MARK, "1");
        }
        // What an editor or a pager would wait for, nobody can type.
        command
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("PAGER", "cat")
            .env("GIT_PAGER", "cat")
            .env("GIT_EDITOR", "true")
            .env("TERM", "dumb");
        let mut child = command.spawn()?;
        let end = Arc::new((Mutex::new(None), Condvar::new()));
        let job = Arc::new(Job {
            pile: pile.clone(),
            command: run.to_owned(),
            began: Instant::now(),
            is_fenced,
            told: AtomicBool::new(false),
            hold: Mutex::new(child.stdin.take()),
            end: Arc::clone(&end),
        });
        let said = child.stderr.take();
        let ended = Arc::clone(&self.ended);
        std::thread::spawn(move || {
            let mut last = End::Lost("How it ended is not known.".to_owned());
            for line in said.into_iter().flat_map(|s| BufReader::new(s).lines()) {
                let Ok(line) = line else { break };
                last = match line.split_once(' ') {
                    Some(("exit", code)) => End::Exit(code.trim().parse().unwrap_or(-1)),
                    Some(("failed", why)) => End::Lost(format!("It did not start: {why}")),
                    _ => continue,
                };
                break;
            }
            let mut slot = locked(&end.0);
            if slot.is_none() {
                *slot = Some(last);
            }
            drop(slot);
            end.1.notify_all();
            if let Some(ended) = ended.get() {
                ended();
            }
            // The keeper stays while something the command left behind runs.
            let _ = child.wait();
        });
        locked(&self.all).insert(pile, Arc::clone(&job));
        Ok(job)
    }

    fn command(
        &self,
        whole: Vec<OsString>,
        from: Option<PathBuf>,
        alone: Option<PathBuf>,
    ) -> Command {
        let mut args: Vec<OsString> = Vec::new();
        for (flag, path) in [("--alone", alone), ("--from", from)] {
            args.extend(
                path.map(|path| [flag.into(), path.into()])
                    .into_iter()
                    .flatten(),
            );
        }
        args.push("--".into());
        args.extend(whole);
        match &self.keeper {
            Keeper::Program(program) => {
                let mut command = Command::new(program);
                command.arg("keep").args(args);
                command
            }
            #[cfg(test)]
            Keeper::Here => tests::keeper(args),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::testkit::cx;
    use super::*;
    use crate::session::block::say_all;

    /// `keep` in shell, for a process that is not the program: the same three promises.
    pub(super) fn keeper(args: Vec<OsString>) -> Command {
        let script = r#"
            [ "$1" = --alone ] && { echo "alone with ${2##*[/\\]}"; shift 2; }
            from=/dev/null; [ "$1" = --from ] && { from=$2; shift 2; }; shift
            exec 3<&0 4>&2; set -m
            "$@" <"$from" 2>&1 3<&- 4>&- & child=$!
            { cat <&3 >/dev/null; kill -TERM -- -$child; sleep 0.3; kill -KILL -- -$child; } >/dev/null 2>&1 4>&- &
            wait $child; echo "exit $?" >&4"#;
        let args: Vec<OsString> = ["-c", script, "keep"]
            .into_iter()
            .map(OsString::from)
            .chain(args)
            .collect();
        crate::native::shell_env::command(crate::native::shell_env::bash(), &args)
    }

    fn shell(cx: &Cx, input: &Value) -> (RunEnd, String) {
        let done = Shell.run(input, cx);
        (done.how, say_all(&done.shown))
    }

    #[test]
    fn a_command_shows_its_output_and_its_exit_code() {
        let (_dir, cx) = cx();
        let (how, text) = shell(&cx, &json!({"run": "echo out; echo err >&2; pwd"}));
        assert_eq!(how, RunEnd::Ok);
        assert!(text.contains("out\nerr\n"), "{text}");
        // Git's bash on Windows names the drive its own way.
        let folder = cx.cwd.file_name().unwrap().to_string_lossy();
        assert!(text.contains(&*folder), "{text}");
        assert!(text.ends_with("exit 0"), "{text}");
        let (how, _) = shell(&cx, &json!({"run": "false | cat"}));
        assert_eq!(
            how,
            RunEnd::Failed { exit: Some(1) },
            "a pipe hides nothing"
        );
        let (how, text) = shell(
            &cx,
            &json!({"run": "echo ok > log; grep 'not ok' log | head"}),
        );
        assert_eq!(how, RunEnd::Ok, "a search that finds nothing did not fail");
        assert!(text.ends_with("exit 1"), "{text}");
    }

    #[test]
    fn a_heavy_command_takes_its_turn_on_the_machine_and_a_light_one_does_not() {
        let (_dir, cx) = cx();
        let set = cx.gate.laws().places.root.join(".cdeck");
        std::fs::create_dir_all(&set).unwrap();
        std::fs::write(set.join("project.toml"), "heavy = [\"echo all\"]\n").unwrap();
        let (_, text) = shell(&cx, &json!({"run": "echo all of it"}));
        assert!(text.contains("alone with heavy.lock\nall of it"), "{text}");
        let (_, text) = shell(&cx, &json!({"run": "echo some"}));
        assert!(!text.contains("alone"), "{text}");
        let (_, text) = quietly("echo all", Duration::from_secs(5), &cx);
        assert!(!text.contains("alone"), "{text}");
    }

    #[test]
    fn one_commands_output_is_the_next_ones_input_by_name() {
        let (_dir, cx) = cx();
        let done = Shell.run(&json!({"run": "seq 1 100000"}), &cx);
        let text = say_all(&done.shown);
        assert!(text.len() < HEAD + TAIL + 200, "{}", text.len());
        assert!(text.contains("\n1\n2\n") && text.contains("\n100000\n"));
        let pile = done.full.unwrap();
        assert!(text.contains(&format!("all of it is #{pile}")));
        let (_, text) = shell(&cx, &json!({"run": "wc -l", "from": format!("#{pile}")}));
        assert!(text.contains("100000"), "{text}");
        let (how, _) = shell(&cx, &json!({"run": "cat", "from": "#99"}));
        assert_eq!(how, RunEnd::Failed { exit: None });
    }

    #[test]
    fn a_long_command_goes_on_in_the_background_and_can_be_waited_for_and_stopped() {
        let (_dir, cx) = cx();
        let done = Shell.run(&json!({"run": "sleep 1.4; echo late", "seconds": 1}), &cx);
        assert!(say_all(&done.shown).contains("Still running as #"));
        assert!(cx.jobs.is_busy());
        let job = done.full.unwrap().0;
        let (how, text) = shell(&cx, &json!({"job": job, "wait": 5}));
        assert_eq!(how, RunEnd::Ok);
        assert!(text.contains("late"), "{text}");
        assert!(!cx.jobs.is_busy());
        let done = Shell.run(&json!({"run": "sleep 60", "background": true}), &cx);
        let job = format!("#{}", done.full.unwrap());
        let start = Instant::now();
        let (how, _) = shell(&cx, &json!({"job": job, "stop": true}));
        assert!(matches!(how, RunEnd::Failed { .. }), "{how:?}");
        assert!(start.elapsed() < Duration::from_secs(3));
    }

    /// Git's bash on Windows has no group for the stand-in to end; `keep` itself asks Windows.
    #[cfg(unix)]
    #[test]
    fn stopping_the_turn_ends_the_command_and_its_children() {
        let (_dir, cx) = cx();
        let cancel = cx.cancel.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(400));
            cancel.cancel();
        });
        let (how, _) = shell(
            &cx,
            &json!({"run": "(while true; do date >> alive; sleep 0.05; done) & echo $!; wait"}),
        );
        assert_eq!(how, RunEnd::Stopped);
        std::thread::sleep(Duration::from_millis(600));
        let alive = || std::fs::metadata(cx.cwd.join("alive")).unwrap().len();
        let before = alive();
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(alive(), before, "the grandchild is gone too");
    }

    #[test]
    fn output_is_shown_as_a_person_would_see_it() {
        assert_eq!(clean("\u{1b}[31mred\u{1b}[0m\r\n"), "red\n");
        assert_eq!(clean("10%\r50%\r100%\ndone"), "100%\ndone");
        assert_eq!(clean("a\u{1b}]8;;http://x\u{7}b\u{1b}]8;;\u{1b}\\c"), "abc");
    }
}
