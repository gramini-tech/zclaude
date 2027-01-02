//! `shell`: run a command. Its output goes from the command straight into a pile; what is read
//! here is only the part that is shown. Whatever a command starts ends with the session.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

use futures_util::future::BoxFuture;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::SetOnce;

pub use self::news::News;
pub use self::quiet::{Came, quietly};
use self::shown::excerpt;
pub use self::shown::{WHOLE, as_read, kept_output};
use super::{Cx, Done, Tool, Touch};
use crate::native::command::{only_answers, only_reads};
use crate::native::gate::act::Act;
use crate::native::opinion::checks::stands;
use crate::native::opinion::{Wants, fired, squeezed};
use crate::native::screen::lines as lines_of;
use crate::session::block::Block;
use crate::session::event::RunEnd;
use crate::session::ids::PileId;
use crate::session::pile::Piles;

mod grep;
mod hint;
mod news;
mod quiet;
mod running;
mod screen;
mod shown;
mod start;
mod variables;

use self::running::STOP_WAIT;
pub use self::running::{End, Job};
use self::start::{Beside, Kind, Started};

pub struct Shell;

#[derive(Debug, Default, Deserialize)]
struct Input {
    run: Option<String>,
    from: Option<Value>,
    seconds: Option<f64>,
    #[serde(flatten)]
    beside: Beside,
    keys: Option<String>,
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
        "Run a command with bash in the project's folder. A failing part of a pipe fails it. `from` gives it a kept output (#12). One that runs longer than `seconds` (120) goes on in the background, as does one with `background`: you are told when it ends, so do not poll. With `lines` you get each line at once, which ends a `wait`: for one that prints only what you act on. With `screen` it has a terminal whose screen you see, for a program that draws or asks. `job`, its number: `wait` for it up to so many seconds, `stop` it, or type `keys` to its screen (`:wq<enter>`, `<esc>`, `<c-c>`). All end with this session; what is to stay up needs `setsid` or a service. To write outside your folders, say why in `outside`. `sudo` is for the user: they are asked, run it in a terminal, and you are told how it ended. `grep -r` leaves out `.git`, `.venv` and `node_modules` unless named."
    }

    fn input(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "run": { "type": "string" },
                "from": { "type": "string" },
                "seconds": { "type": "number" },
                "background": { "type": "boolean" },
                "lines": { "type": "boolean" },
                "screen": { "type": "boolean" },
                "keys": { "type": "string" },
                "job": { "type": "string" },
                "wait": { "type": "number" },
                "stop": { "type": "boolean" },
                "outside": { "type": "string" }
            }
        })
    }

    fn touch(&self, input: &Value) -> Touch {
        if input.get("job").is_some() && input.get("keys").is_none() {
            Touch::Read
        } else {
            Touch::Run
        }
    }

    fn acts(&self, input: &Value, _: &Path) -> Vec<Act> {
        let input_of: Input = serde_json::from_value(input.clone()).unwrap_or_default();
        // A line that is typed to a program may be a command as much as one that is run.
        let typed = input_of.keys.as_deref().map(lines_of).unwrap_or_default();
        let Some(run) = input_of.run else {
            return typed.iter().map(|line| Act::run(line, None)).collect();
        };
        let act = Act {
            can_be_handed: input_of.from.is_none(),
            ..Act::run(&run, input_of.outside)
        };
        let act = act.with(input, &[("background", "run_in_background")]);
        vec![act.within(input_of.seconds)]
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
    let apart = ["job", "from", "background", "lines", "screen", "outside"];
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

/// The kept output that is to be a command's input.
fn kept(input: &Input, cx: &Cx) -> Result<Option<PathBuf>, String> {
    let Some(pile) = input.from.as_ref().map(number) else {
        return Ok(None);
    };
    if input.beside.screen {
        return Err("A program with a `screen` is typed to, and takes no `from`.".to_owned());
    }
    let path = cx.piles.path(&pile).filter(|path| path.is_file());
    path.map(Some)
        .ok_or_else(|| format!("There is no output #{pile}."))
}

async fn started(run: &str, input: &Input, cx: &Cx) -> Result<Done, String> {
    let from = kept(input, cx)?;
    // What a command in the background changes is not known: other work goes on beside it.
    let is_apart = input.beside.is_apart();
    let before = if is_apart || only_reads(run) {
        None
    } else {
        cx.blocking(|cx| cx.undo.state(&cx.cwd, &cx.piles)).await
    };
    let start = crate::model::time::system();
    let how = Started {
        from,
        is_fenced: input.outside.is_none(),
        in_turn: true,
        kind: input.beside.kind(),
    };
    let job = cx.jobs.start(run, how, cx);
    let job = job
        .await
        .map_err(|error| format!("The command did not start: {error}"))?;
    if job.has_screen() {
        return Ok(screen::at_rest(&job, 0, Some(input.seconds.unwrap_or(screen::REST)), cx).await);
    }
    if is_apart {
        return Ok(goes_on(&job.pile));
    }
    let seconds = cx.gate.laws().waits.seconds(input.seconds);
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
#[must_use]
pub fn whole_seconds(seconds: f64) -> u64 {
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
    if let Some(keys) = &input.keys {
        let wait = input.wait.as_ref().and_then(Value::as_f64);
        return screen::keyed(&job, keys, wait, cx).await;
    }
    // `wait: true` is a wait of the usual length.
    let seconds = match &input.wait {
        None | Some(Value::Bool(false) | Value::Null) => 0,
        Some(n) => cx.gate.laws().waits.seconds(n.as_f64()),
    };
    follow(&job, Duration::from_secs(seconds), cx).await
}

/// Wait for a command, and end it when the turn is stopped.
async fn follow(job: &Arc<Job>, limit: Duration, cx: &Cx) -> Done {
    let (_waits, is_stopped) = (job.waits(), job.attended(limit, cx).await);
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
    let (text, screen) = if job.has_screen() {
        (String::new(), screen::shown(job, cx))
    } else {
        (excerpt(&cx.piles, &job.pile, len), None)
    };
    let has_failed = !matches!(end, None | Some(End::Exit(0))) && job.is_fenced;
    let hint = has_failed.then(|| hint::of(&text, &cx.gate)).flatten();
    if !text.is_empty() {
        shown.push(Block::Code {
            text,
            lang: None,
            at: None,
        });
    }
    shown.extend(screen);
    let (how, words) = outcome(job, end);
    shown.extend(words.map(Block::text));
    shown.extend(hint.map(Block::text));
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
        Some(End::Exit(code)) if is_failure(code) => {
            (RunEnd::Failed { exit: Some(code) }, job.long())
        }
        // The code is shown, and is no failure.
        Some(End::Exit(_)) => (RunEnd::Ok, job.long()),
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
    /// What hooks have added to the variables.
    added: Mutex<Vec<(OsString, OsString)>>,
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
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
            added: Mutex::default(),
        }
    }

    /// Let commands reach the tools: see [`crate::native::z`].
    pub fn give(&self, door: (PathBuf, String)) {
        let _ = self.door.set(door);
    }

    /// Have the session look whether there is something to do.
    pub fn wake(&self) {
        if let Some(told) = self.ended.get() {
            told();
        }
    }

    /// Have `ended` called whenever a command ends.
    pub fn on_end(&self, ended: impl Fn() + Send + Sync + 'static) {
        let _ = self.ended.set(Box::new(ended));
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
}

#[cfg(test)]
mod tests {
    use std::process::Command;
    use std::time::Instant;

    use super::super::testkit::{cx, held};
    use super::*;
    use crate::session::block::say_all;

    /// `keep` in shell, for a process that is not the program: the same three promises.
    pub(super) fn keeper(args: Vec<OsString>) -> Command {
        let script = r#"
            [ "$1" = --screen ] && { shift 2; exec 4>&2 2>&1; cat | "$@"; echo "exit $?" >&4; exit; }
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
    fn whether_a_command_that_was_stopped_for_its_time_passes_is_not_known() {
        let (_dir, cx) = cx();
        let came = |run: &str, ms: u64| held(quietly(run, Duration::from_millis(ms), &cx)).0;
        assert_eq!(came("true", 5000), Came::Passed);
        assert_eq!(came("exit 3", 5000), Came::Failed);
        assert_eq!(came("sleep 20", 200), Came::Unknown);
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
    fn a_program_with_a_screen_is_typed_to_and_shows_what_came_of_it() {
        let (_dir, cx) = cx();
        let input = json!({"run": "printf 'name? '; read -r n; echo \"hello $n\"; read -r n", "screen": true});
        let done = held(Shell.run(&input, &cx));
        let text = say_all(&done.shown);
        assert!(text.contains("name?\n[cursor: line 1, column 7]"), "{text}");
        let job = done.full.unwrap().0;
        let keys = json!({"job": job, "keys": "Ada<lt>", "wait": 1});
        // Nobody echoes here, so nothing comes, and the wait is what was asked for.
        assert_eq!(shell(&cx, &keys).0, RunEnd::Ok);
        cx.jobs
            .get(&job.as_str().into())
            .unwrap()
            .hears(b"\n".to_vec());
        let (_, text) = shell(&cx, &json!({"job": job, "wait": 1}));
        assert!(text.contains("hello Ada<"), "{text}");
        let acts = |input: Value| Shell.acts(&input, &cx.cwd).len();
        assert_eq!(acts(json!({"job": job, "keys": "rm -rf x<enter>"})), 1);
        assert_eq!(acts(json!({"job": job, "keys": "<down>j"})), 0);
        let (how, _) = shell(&cx, &json!({"job": job, "stop": true}));
        assert!(!cx.jobs.is_busy(), "{how:?}");
        let plain = held(Shell.run(&json!({"run": "sleep 9", "background": true}), &cx));
        let keys = json!({"job": plain.full.unwrap().0, "keys": "x"});
        assert_eq!(shell(&cx, &keys).0, RunEnd::Failed { exit: None });
    }

    #[test]
    fn who_follows_a_command_hears_each_line_once_and_then_its_end() {
        let (_dir, cx) = cx();
        let run = "echo one; until [ -e go ]; do sleep 0.05; done; echo two; printf rest";
        held(Shell.run(&json!({"run": run, "lines": true}), &cx));
        let heard = |wanted: &str| {
            let until = Instant::now() + Duration::from_secs(10);
            loop {
                if let Some(news) = cx.jobs.news(&cx.piles).pop() {
                    assert!(news.how.contains(wanted), "{news:?}");
                    return news.output;
                }
                assert!(Instant::now() < until, "nothing was heard");
                std::thread::sleep(Duration::from_millis(20));
            }
        };
        assert_eq!(heard("has printed").trim_end(), "one");
        assert_eq!(cx.jobs.news(&cx.piles).len(), 0, "each line once");
        std::fs::write(cx.cwd.join("go"), "").unwrap();
        let mut rest = heard("has ");
        while cx.jobs.is_busy() || !rest.contains("rest") {
            rest.push_str(&heard("has "));
        }
        assert_eq!(rest.trim_end(), "two\nrest");
        assert_eq!(cx.jobs.news(&cx.piles).len(), 0);
    }

    #[test]
    fn a_wait_for_a_command_that_is_followed_is_over_with_its_next_line() {
        let (_dir, cx) = cx();
        let run = "sleep 0.3; echo ready; sleep 30";
        let job = held(Shell.run(&json!({"run": run, "lines": true}), &cx)).full;
        let job = job.unwrap().0;
        let began = Instant::now();
        let (_, text) = shell(&cx, &json!({"job": job, "wait": 20}));
        assert!(text.contains("ready"), "{text}");
        assert!(began.elapsed() < Duration::from_secs(10), "{text}");
        shell(&cx, &json!({"job": job, "stop": true}));
    }

    #[test]
    fn the_end_of_a_command_is_no_news_while_somebody_waits_for_it() {
        let (_dir, cx) = cx();
        shell(&cx, &json!({"run": "echo one", "background": true}));
        let until = Instant::now() + Duration::from_secs(10);
        while cx.jobs.is_busy() {
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(20));
        }
        let job = locked(&cx.jobs.all).values().next().cloned().unwrap();
        let waits = job.waits();
        assert_eq!(cx.jobs.news(&cx.piles), []);
        drop(waits);
        assert_eq!(cx.jobs.news(&cx.piles).len(), 1);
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
