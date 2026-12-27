//! `shell`: run a command. Its output goes from the command straight into a pile; what is read
//! here is only the part that is shown. Whatever a command starts ends with the session.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use futures_util::future::BoxFuture;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::process::ChildStdin;
use tokio::sync::{SetOnce, watch};

pub use self::quiet::quietly;
pub use self::shown::WHOLE;
use self::shown::excerpt;
use super::{Cx, Done, Tool, Touch};
use crate::native::cancel::Cancel;
use crate::native::command::{only_answers, only_reads};
use crate::native::fence;
use crate::native::gate::act::Act;
use crate::native::heavy;
use crate::native::opinion::checks::stands;
use crate::native::opinion::{Wants, fired, squeezed};
use crate::native::shell_env;
use crate::session::block::Block;
use crate::session::event::RunEnd;
use crate::session::ids::PileId;
use crate::session::pile::Piles;

const SECONDS_DEFAULT: u64 = 120;
/// How long a stopped command gets before the call returns without it.
const STOP_WAIT: Duration = Duration::from_secs(4);

mod grep;
mod quiet;
mod running;
mod shown;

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
        "Run a command with bash in the project's folder. A failing part of a pipe fails the command. All output is kept under a number, such as #12; you are shown its start and end. A command that is still running after `seconds` (120 unless given) goes on in the background, and so does one started with `background`: you are told when it ends, so do not poll. All of them end with this session: one that is to stay up afterwards needs a session of its own (`setsid`, or a service) and a file for its output. `job` with `wait` waits up to that many seconds for one, with `stop` ends it. One that must write outside the folders you were told of says why in `outside`. `grep -r` leaves out `.git`, `.venv` and `node_modules` unless you name them."
    }

    fn input(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "run": { "type": "string" },
                "from": { "type": "string", "description": "A kept output, such as #12, as input" },
                "seconds": { "type": "number" },
                "background": { "type": "boolean" },
                "job": { "type": "string", "description": "A command in the background, such as #12" },
                "wait": { "type": "number" },
                "stop": { "type": "boolean" },
                "outside": { "type": "string" }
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

    fn run<'a>(&'a self, input: &'a Value, cx: &'a Cx) -> BoxFuture<'a, Done> {
        Box::pin(async move {
            let given = input.clone();
            match cx.blocking(move |cx| stood(&given, cx)).await {
                Some(done) => done,
                None => run(input, cx).await,
            }
        })
    }
}

/// The answer to a plain line of checks that has passed, where nothing has changed since.
fn stood(input: &Value, cx: &Cx) -> Option<Done> {
    let given = |key: &str| {
        input
            .get(key)
            .is_some_and(|v| !v.is_null() && *v != json!(false))
    };
    let apart = ["job", "from", "background", "outside"];
    if apart.into_iter().any(given) {
        return None;
    }
    let command = input.get("run")?.as_str()?;
    let said = cx.past.judge(cx, |work| stands::answer(work, command))??;
    let counted = fired(stands::UNCHANGED, Wants::Leave, &[squeezed(command)], "");
    if let Err(error) = cx.journal.append(counted) {
        tracing::warn!(%error, "it is not counted that a check was not run");
    }
    Some(Done::ok(vec![Block::text(said)]))
}

/// Run a command, whatever ran before it: what follows an edit has something new to look at.
pub async fn run(input: &Value, cx: &Cx) -> Done {
    let input: Input = match serde_json::from_value(input.clone()) {
        Ok(input) => input,
        Err(error) => return Done::failed(format!("{error}")),
    };
    if let Some(job) = &input.job {
        return on_job(&number(job), &input, cx).await;
    }
    let Some(run) = input.run.as_deref().filter(|r| !r.trim().is_empty()) else {
        return Done::failed("`run` is missing.");
    };
    let done = started(run, &input, cx).await;
    done.unwrap_or_else(Done::failed)
}

async fn started(run: &str, input: &Input, cx: &Cx) -> Result<Done, String> {
    let pile = input.from.as_ref().map(number);
    let kept = pile.map(|pile| {
        let path = cx.piles.path(&pile).filter(|p| p.is_file());
        path.ok_or_else(|| format!("There is no output #{pile}."))
    });
    let from = kept.transpose()?;
    // What a command in the background changes is not known: other work goes on beside it.
    let before = if input.background || only_reads(run) {
        None
    } else {
        cx.blocking(|cx| cx.undo.state(&cx.cwd, &cx.piles)).await
    };
    let start = std::time::SystemTime::now();
    let job = cx.jobs.start(run, from, input.outside.is_none(), true, cx);
    let job = job
        .await
        .map_err(|error| format!("The command did not start: {error}"))?;
    if input.background {
        return Ok(goes_on(&job.pile));
    }
    let seconds = input.seconds.map_or(SECONDS_DEFAULT, whole_seconds);
    let mut done = follow(&job, Duration::from_secs(seconds), cx).await;
    let seen = cx.blocking(move |cx| {
        cx.files.ran_since(start);
        before.map(|before| cx.undo.since(&before, &cx.cwd, &cx.piles))
    });
    done.touched = seen.await.unwrap_or_default();
    Ok(done)
}

/// What is said of a command that was started in the background.
fn goes_on(pile: &PileId) -> Done {
    let output = Block::Output {
        pile: pile.clone(),
        from: 0,
        len: 0,
        exit: None,
    };
    let said = Block::text(format!("Running in the background as #{pile}."));
    Done {
        full: Some(pile.clone()),
        ..Done::ok(vec![said, output])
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

async fn on_job(pile: &PileId, input: &Input, cx: &Cx) -> Done {
    let Some(job) = cx.jobs.get(pile) else {
        return Done::failed(format!("There is no command #{pile} in this session."));
    };
    if input.stop {
        job.stop();
        job.ended(STOP_WAIT).await;
        return finished(&job, cx).await;
    }
    // `wait: true` is a wait of the usual length.
    let seconds = match &input.wait {
        None | Some(Value::Bool(false) | Value::Null) => 0,
        Some(n) => n.as_f64().map_or(SECONDS_DEFAULT, whole_seconds),
    };
    follow(&job, Duration::from_secs(seconds), cx).await
}

/// Wait for a command, and end it when the turn is stopped.
async fn follow(job: &Arc<Job>, limit: Duration, cx: &Cx) -> Done {
    let is_stopped = job.attended(limit, &cx.cancel).await;
    let mut done = finished(job, cx).await;
    if is_stopped {
        done.how = RunEnd::Stopped;
    }
    done
}

async fn finished(job: &Arc<Job>, cx: &Cx) -> Done {
    let job = Arc::clone(job);
    cx.blocking(move |cx| stands_now(&job, cx)).await
}

/// How a command stands: its output so far, and its end if it has one.
fn stands_now(job: &Job, cx: &Cx) -> Done {
    let end = job.end();
    if end.is_some() {
        job.told.store(true, Ordering::SeqCst);
    }
    let exit = match end {
        Some(End::Exit(code)) => Some(code),
        _ => None,
    };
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
    let (how, words) = outcome(job, end);
    shown.extend(words.map(Block::text));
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

/// What a command's end is for the call that ran it, and what else is said of it.
fn outcome(job: &Job, end: Option<End>) -> (RunEnd, Option<String>) {
    let is_failure = |code: i32| code != 0 && !only_answers(&job.command, code);
    match end {
        None => {
            let seconds = job.began.elapsed().as_secs();
            let words = format!(
                "Still running as #{} after {seconds} s. You are told when it ends.",
                job.pile
            );
            (RunEnd::Ok, Some(words))
        }
        Some(End::Exit(code)) if is_failure(code) => (RunEnd::Failed { exit: Some(code) }, None),
        // The code is shown, and is no failure.
        Some(End::Exit(_)) => (RunEnd::Ok, None),
        Some(End::Lost(why)) => (RunEnd::Failed { exit: None }, Some(why)),
    }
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
pub type ShellEnv = SetOnce<Vec<(OsString, OsString)>>;

type Told = Box<dyn Fn() + Send + Sync>;

/// The commands of one session.
pub struct Jobs {
    keeper: Keeper,
    env: Arc<ShellEnv>,
    all: Mutex<BTreeMap<PileId, Arc<Job>>>,
    /// Called whenever a command ends.
    ended: Arc<OnceLock<Told>>,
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
    end: watch::Sender<Option<End>>,
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Job {
    #[must_use]
    pub fn end(&self) -> Option<End> {
        self.end.borrow().clone()
    }

    pub fn stop(&self) {
        locked(&self.hold).take();
    }

    /// Until it ends, or `limit` passes.
    async fn ended(&self, limit: Duration) {
        let mut end = self.end.subscribe();
        let _ = tokio::time::timeout(limit, end.wait_for(Option::is_some)).await;
    }

    /// Until it ends, or `limit` passes. When its turn is stopped, which may have been before it
    /// began, it is ended: whether that was so.
    async fn attended(&self, limit: Duration, cancel: &Cancel) -> bool {
        let ended = self.ended(limit);
        tokio::select! {
            () = ended => {}
            () = cancel.cancelled() => {}
        }
        let is_stopped = cancel.is_cancelled() && self.end().is_none();
        if is_stopped {
            self.stop();
            self.ended(STOP_WAIT).await;
        }
        is_stopped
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

    async fn start(
        &self,
        run: &str,
        from: Option<PathBuf>,
        is_fenced: bool,
        in_turn: bool,
        cx: &Cx,
    ) -> std::io::Result<Arc<Job>> {
        let mut whole = vec![shell_env::bash().to_owned()];
        whole.extend(["-o", "pipefail", "-c", &grep::ahead(run)].map(OsString::from));
        let laws = cx.gate.laws();
        laws.fence.ready().await;
        let is_fenced = is_fenced && laws.fence.holds();
        if is_fenced {
            whole = laws.fence.around(whole);
        }
        let alone = (in_turn && heavy::is(&laws.places.root, run))
            .then(|| laws.places.home.join(heavy::FILE));
        let mut command = self.command(whole, from, alone);
        // From here to the end nothing is waited for, so no output is left without its command.
        let (pile, output) = cx.piles.grow()?;
        command
            .current_dir(&cx.cwd)
            .stdin(Stdio::piped())
            .stdout(output)
            .stderr(Stdio::piped());
        self.set_variables(&mut command);
        if is_fenced {
            command.env(fence::MARK, "1");
        }
        let mut child = tokio::process::Command::from(command).spawn()?;
        let job = Arc::new(Job {
            pile: pile.clone(),
            command: run.to_owned(),
            began: Instant::now(),
            is_fenced,
            told: AtomicBool::new(false),
            hold: Mutex::new(child.stdin.take()),
            end: watch::Sender::new(None),
        });
        let heard = running::Heard {
            job: Arc::downgrade(&job),
            piles: cx.piles.clone(),
            ended: Arc::clone(&self.ended),
        };
        tokio::spawn(heard.out(child));
        locked(&self.all).insert(pile, Arc::clone(&job));
        Ok(job)
    }

    fn set_variables(&self, command: &mut Command) {
        if let Some(env) = self.env.get() {
            command.env_clear().envs(env.iter().cloned());
        }
        if let Some((folder, at)) = self.door.get()
            && let Some(path) = running::path_with(folder, self.env.get())
        {
            command.env("PATH", path).env(crate::native::z::VAR, at);
        }
        // What an editor or a pager would wait for, nobody can type.
        command
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("PAGER", "cat")
            .env("GIT_PAGER", "cat")
            .env("GIT_EDITOR", "true")
            .env("TERM", "dumb");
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
    use super::super::testkit::{cx, held};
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
        let done = held(Shell.run(input, cx));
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
        let (_, text) = held(quietly("echo all", Duration::from_secs(5), &cx));
        assert!(!text.contains("alone"), "{text}");
    }

    #[test]
    fn one_commands_output_is_the_next_ones_input_by_name() {
        let (_dir, cx) = cx();
        let done = held(Shell.run(&json!({"run": "seq 1 100000"}), &cx));
        let text = say_all(&done.shown);
        assert!(text.len() < 8 * 1024 + 200, "{}", text.len());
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
        let done = held(Shell.run(&json!({"run": "sleep 1.4; echo late", "seconds": 1}), &cx));
        assert!(say_all(&done.shown).contains("Still running as #"));
        assert!(cx.jobs.is_busy());
        let job = done.full.unwrap().0;
        let (how, text) = shell(&cx, &json!({"job": job, "wait": 5}));
        assert_eq!(how, RunEnd::Ok);
        assert!(text.contains("late"), "{text}");
        assert!(!cx.jobs.is_busy());
        let done = held(Shell.run(&json!({"run": "sleep 60", "background": true}), &cx));
        let job = format!("#{}", done.full.unwrap());
        let start = Instant::now();
        let (how, _) = shell(&cx, &json!({"job": job, "stop": true}));
        assert!(matches!(how, RunEnd::Failed { .. }), "{how:?}");
        assert!(start.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn a_stop_that_came_before_the_command_began_ends_it_too() {
        let (_dir, cx) = cx();
        cx.cancel.cancel();
        let start = Instant::now();
        let (how, _) = shell(&cx, &json!({"run": "sleep 30"}));
        assert_eq!(how, RunEnd::Stopped);
        assert!(start.elapsed() < STOP_WAIT * 2, "{:?}", start.elapsed());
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
}
