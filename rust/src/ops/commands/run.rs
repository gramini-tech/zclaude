//! `cdeck run "<prompt>"`: one prompt to a session, its answer on standard output. The session
//! is one like any other: it can be watched and answered elsewhere meanwhile, and gone on with
//! afterwards.

use std::io::{IsTerminal as _, Write as _};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde_json::{Map, Value, json};

use crate::model::api::Client;
use crate::model::cli::{self, CliError, Outcome, Parsed, exit};
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::model::spelling::real;
use crate::session::ask::{Ask, Stops};
use crate::session::block::{Block, say_all};
use crate::session::event::{Body, Event, Fault, Part, RunEnd, TurnEnd};
use crate::session::ids::{AskId, ItemId};
use crate::session::options::{EFFORT, FOLDERS, MODE, TIER, WITHIN, folders_in};
use crate::session::reading::{Glance, Reading as _};
use crate::session::talk::Talk;

mod piped;

use piped::piped;

/// The session waits for an answer that nobody here can give.
const WAITING: i32 = 3;
/// Where this talks from, as the log names it.
const AT: &str = "terminal";
/// How long the first of what is piped in may take when there is a prompt without it.
const FIRST: Duration = Duration::from_secs(3);
/// How long the daemon may take to start.
const START: Duration = Duration::from_secs(15);

#[derive(Debug, Default, PartialEq, Eq)]
struct Asked {
    prompt: String,
    json: bool,
    on: Option<String>,
    tier: Option<String>,
    effort: Option<String>,
    mode: Option<String>,
    /// The minutes it may take.
    within: Option<u32>,
    /// Folders beside this one that it may work in.
    folders: Vec<PathBuf>,
    profile: Option<String>,
    resume: Option<String>,
    /// The machine to open it on: its name, or `any` for the one with the most room.
    at: Option<String>,
    /// The container image to work in.
    image: Option<String>,
}

/// A time as its minutes.
fn minutes(text: &str) -> Result<u32, CliError> {
    let text = text.trim();
    let (number, each) = match text.strip_suffix('h') {
        Some(hours) => (hours, 60),
        None => (text.strip_suffix('m').unwrap_or(text), 1),
    };
    let count = number.parse::<u32>().ok().filter(|count| *count > 0);
    let all = count.and_then(|count| count.checked_mul(each));
    all.ok_or_else(|| CliError::usage("--within takes minutes or hours, such as 90m or 8h."))
}

/// An argument as its name and the value written with it.
fn split(arg: &str) -> (&str, Option<&str>) {
    let pair = arg.split_once('=').filter(|_| arg.starts_with("--"));
    pair.map_or((arg, None), |(name, value)| (name, Some(value)))
}

fn parse(args: &[String]) -> Result<Asked, CliError> {
    let mut asked = Asked::default();
    let mut words: Vec<&str> = Vec::new();
    let mut within = None;
    let mut folder = None;
    let mut rest = args.iter().map(String::as_str);
    while let Some(arg) = rest.next() {
        let (name, inline) = split(arg);
        let into = match name {
            "--" => {
                words.extend(rest.by_ref());
                continue;
            }
            "--json" => {
                asked.json = true;
                continue;
            }
            "--within" => &mut within,
            "--add-dir" => &mut folder,
            flag if flag.starts_with("--") => asked.option(flag)?,
            word => {
                words.push(word);
                continue;
            }
        };
        let value = inline.or_else(|| rest.next()).filter(|v| !v.is_empty());
        let value = value.ok_or_else(|| CliError::usage(format!("{name} needs a value.")))?;
        *into = Some(value.to_owned());
        asked.folders.extend(folder.take().map(PathBuf::from));
    }
    asked.prompt = words.join(" ");
    asked.within = within.as_deref().map(minutes).transpose()?;
    Ok(asked)
}

pub fn run(parsed: &Parsed, env: &Env) -> Outcome {
    let mut asked = parse(&parsed.passthrough)?;
    // What is piped in goes with the prompt, or is the prompt.
    let waits = asked.prompt.is_empty() || asked.prompt == "-";
    if asked.prompt == "-" {
        asked.prompt.clear();
    }
    if !std::io::stdin().is_terminal() {
        let piped = piped(std::io::stdin(), (!waits).then_some(FIRST))?.unwrap_or_else(|| {
            cli::warn("Nothing was piped in, so the prompt goes as it is.");
            String::new()
        });
        if !piped.trim().is_empty() {
            if !asked.prompt.is_empty() {
                asked.prompt.push_str("\n\n");
            }
            asked.prompt.push_str(piped.trim_end());
        }
    }
    if asked.prompt.trim().is_empty() {
        return Err(CliError::usage("There is no prompt.")
            .with_hint("For example: cdeck run \"fix the failing test\""));
    }
    let home = super::home(env)?;
    let _ = crate::launch::ensure_router(&home, env, START);
    let mut talk = session(&home, &asked)?;
    let name = talk.name();
    if let Some(note) = &talk.note {
        cli::warn(note);
    }
    let mut watch = Watch {
        json: asked.json,
        steps: std::io::stderr().is_terminal() && !asked.json && !parsed.flag("quiet"),
        ..Watch::of(talk.say(&[Block::text(&asked.prompt)])?)
    };
    stop_on_ctrl_c(talk.clone(), Arc::clone(&watch.is_between));
    if watch.steps
        && let Ok(Some(waits)) = talk.waits()
    {
        cli::info(&waits);
    }
    talk.follow(&mut |value| watch.take(value))?;
    if watch.steps {
        cli::info(&format!("Go on with it: cdeck run --resume {name} \"…\""));
    }
    outcome(watch.end, &name)
}

/// What this command answers with.
fn outcome(end: Option<End>, name: &str) -> Outcome {
    match end {
        Some(End::Turn(TurnEnd::Done)) | None => Ok(exit::OK),
        Some(End::Turn(TurnEnd::Stopped)) => Ok(exit::INTERRUPTED),
        Some(End::Closed) => {
            cli::warn("The session was ended before this was done.");
            Ok(exit::INTERRUPTED)
        }
        Some(End::Turn(TurnEnd::Failed(fault))) => Err(failed(fault)),
        Some(End::Turn(other)) => Err(CliError::internal(format!(
            "The turn ended: {}",
            word_of(&other)
        ))),
        Some(End::Asked(title)) => Err(CliError::new(
            WAITING,
            format!("It waits for an answer: {title}"),
        )
        .with_hint(format!("The session is {name}; answer it in `cdeck open`."))),
    }
}

fn word_of(end: &TurnEnd) -> String {
    match serde_json::to_value(end) {
        Ok(Value::String(word)) => word,
        Ok(other) => other.to_string(),
        Err(_) => String::new(),
    }
}

fn failed(fault: Fault) -> CliError {
    let error = CliError::internal(fault.what);
    if fault.next.is_empty() {
        error
    } else {
        error.with_hint(fault.next)
    }
}

impl Asked {
    /// Where the value of an option goes.
    fn option(&mut self, flag: &str) -> Result<&mut Option<String>, CliError> {
        Ok(match flag {
            "--on" => &mut self.on,
            "--tier" => &mut self.tier,
            "--effort" => &mut self.effort,
            "--mode" => &mut self.mode,
            "--profile" => &mut self.profile,
            "--resume" => &mut self.resume,
            "--in" => &mut self.image,
            "--at" => &mut self.at,
            _ => {
                return Err(CliError::usage(format!("`cdeck run` has no {flag}."))
                    .with_hint("`cdeck help run` lists its options."));
            }
        })
    }

    /// On this machine a folder is named as anywhere else in a terminal; on another by its whole path.
    fn whole_folders(&self) -> Result<Vec<PathBuf>, CliError> {
        let is_here = self.at.is_none();
        let whole = |folder: &PathBuf| {
            let folder = if is_here {
                real(folder).ok().filter(|folder| folder.is_dir())
            } else {
                Some(folder.clone()).filter(|folder| folder.is_absolute())
            };
            folder.ok_or_else(|| {
                CliError::usage("--add-dir takes a folder that is there.")
                    .with_hint("On another machine it is named by its whole path.")
            })
        };
        self.folders.iter().map(whole).collect()
    }

    /// The options that were given, beside the tier.
    fn set(&self) -> Result<Map<String, Value>, CliError> {
        let all = [
            (EFFORT, json!(self.effort)),
            (MODE, json!(self.mode)),
            (WITHIN, json!(self.within)),
            (FOLDERS, json!(folders_in(&self.whole_folders()?))),
        ];
        let given = all.into_iter().filter(|(_, value)| !value.is_null());
        Ok(given.map(|(key, value)| (key.to_owned(), value)).collect())
    }
}

/// Open the session, or find the one to go on with.
fn session(home: &Home, asked: &Asked) -> Result<Talk, CliError> {
    if let Some(word) = &asked.resume {
        if asked.at.is_some() {
            return Err(CliError::usage("A session stays on its machine.")
                .with_hint("Name it with its machine: --resume <machine>/<session>."));
        }
        let (_, id) = super::session_at(Client::connect(home)?, word)?;
        let machine = word.split_once('/').map(|(machine, _)| machine.trim());
        let talk = Talk::resume(home, AT, machine, id)?;
        let mut values = asked.set()?;
        values.extend(asked.tier.iter().map(|tier| (TIER.to_owned(), json!(tier))));
        if !values.is_empty() {
            talk.set(&Value::Object(values))?;
        }
        return Ok(talk);
    }
    let cwd = std::env::current_dir()?;
    let open = json!({
        "cwd": cwd, "harness": asked.on, "tier": asked.tier, "profile": asked.profile,
        "at": asked.at, "image": asked.image, "set": asked.set()?,
    });
    Talk::open(home, AT, open).map_err(CliError::from)
}

/// Ctrl-C ends the turn and lets its end be read; a second one leaves at once, and so does the
/// first where no turn runs.
fn stop_on_ctrl_c(talk: Talk, is_between: Arc<AtomicBool>) {
    std::thread::spawn(move || {
        let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        else {
            return;
        };
        if runtime.block_on(tokio::signal::ctrl_c()).is_err() {
            return;
        }
        let has_turn = !is_between.load(Ordering::SeqCst);
        if has_turn && talk.stop().is_ok() && runtime.block_on(tokio::signal::ctrl_c()).is_err() {
            return;
        }
        std::process::exit(exit::INTERRUPTED);
    });
}

#[derive(Debug, PartialEq, Clone)]
enum End {
    Turn(TurnEnd),
    Asked(String),
    /// The session was ended under it.
    Closed,
}

/// Reads the session's events and shows them as they come.
struct Watch {
    item: ItemId,
    json: bool,
    /// Whether what it does is shown on standard error.
    steps: bool,
    /// What nobody has answered and a part of the work waits for.
    open: Vec<(AskId, String)>,
    /// What the session is at, by what was read here.
    now: Glance,
    /// Its turn has ended and the work goes on: a member is at it, or a wake is to come.
    is_between: Arc<AtomicBool>,
    has_ended: bool,
    end: Option<End>,
}

impl Watch {
    fn of(item: ItemId) -> Self {
        Self {
            item,
            json: false,
            steps: false,
            open: vec![],
            now: Glance::default(),
            is_between: Arc::default(),
            has_ended: false,
            end: None,
        }
    }

    /// Whether to read on.
    fn take(&mut self, value: Value) -> bool {
        // Words on their way have no number; their event brings them whole.
        if value.get("seq").is_none() {
            return true;
        }
        if self.json {
            print(&value);
        }
        let Ok(event) = serde_json::from_value::<Event>(value) else {
            return true;
        };
        self.now.take(&event);
        self.has_ended |= event.body.end_of(&self.item).is_some();
        match event.body {
            Body::Ended { how, .. } if self.has_ended && how != TurnEnd::Done => {
                self.end = Some(End::Turn(how));
            }
            Body::Replied { parts, .. } => self.reply(&parts),
            Body::Shown { blocks, .. } if !self.json => cli::out(&say_all(&blocks)),
            Body::Asked(ask) => self.asked(ask),
            Body::Answered { ask, .. } => self.open.retain(|(id, _)| *id != ask),
            Body::Ran { how, shown, .. } if self.steps && how != RunEnd::Ok => warn_of(&shown),
            // Ended from elsewhere: no word of the turn's end follows.
            Body::Closed => self.end = Some(End::Closed),
            _ => {}
        }
        self.end = self.end.take().or_else(|| self.is_over());
        self.end.is_none()
    }

    /// The end, once nothing goes on by itself: the work is no more done with its first turn than
    /// a member's that it waits for.
    fn is_over(&self) -> Option<End> {
        if !self.has_ended || !self.now.unanswered().is_empty() {
            self.is_between.store(false, Ordering::SeqCst);
            return None;
        }
        let children = self.now.children().values();
        let at_work = children.filter(|child| child.at_work).count();
        let wakes = self.now.laters().len();
        if at_work + wakes == 0 {
            let asked = self.open.last().map(|(_, title)| End::Asked(title.clone()));
            return Some(asked.unwrap_or(End::Turn(TurnEnd::Done)));
        }
        let was_between = self.is_between.swap(true, Ordering::SeqCst);
        if self.steps && !was_between {
            cli::info(&format!(
                "It goes on by itself: {at_work} at work for it, {wakes} wakes to come. Ctrl-C leaves it to that."
            ));
        }
        None
    }

    fn asked(&mut self, ask: Ask) {
        match ask.stops {
            Stops::Nothing => {}
            Stops::Item(_) => self.open.push((ask.id, ask.title)),
            Stops::All => self.end = Some(End::Asked(ask.title)),
        }
    }

    fn reply(&self, parts: &[Part]) {
        for part in parts {
            match part {
                Part::Text { text, .. } if !self.json => cli::out(text),
                _ => {}
            }
        }
        if self.steps {
            for call in crate::session::event::calls(parts) {
                cli::info(&step(&call.name, &call.input));
            }
        }
    }
}

/// An event as a line of JSON.
fn print(event: &Value) {
    let mut out = std::io::stdout();
    let _ = writeln!(out, "{event}");
    let _ = out.flush();
}

/// The last line of what a call that failed said.
fn warn_of(shown: &[Block]) {
    let text = say_all(shown);
    cli::warn(text.lines().last().unwrap_or("it failed"));
}

/// A call as one line.
fn step(name: &str, input: &Value) -> String {
    let here = std::env::current_dir().unwrap_or_default();
    format!(
        "{name} {}",
        crate::native::tools::about::summary(input, &here)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(all: &[&str]) -> Vec<String> {
        all.iter().map(|a| (*a).to_owned()).collect()
    }

    #[test]
    fn a_session_ended_from_elsewhere_ends_the_wait() {
        let mut watch = Watch::of("i".into());
        assert!(
            watch.take(json!({ "event": "closed" })),
            "words on their way"
        );
        let closed = json!({ "seq": 9, "at_ms": 1, "event": "closed" });
        assert!(!watch.take(closed));
        assert_eq!(watch.end, Some(End::Closed));
    }

    #[test]
    fn a_pipe_that_is_left_open_does_not_hold_the_prompt_up() {
        let soon = Some(Duration::from_millis(50));
        let (open, held) = std::io::pipe().unwrap();
        assert_eq!(piped(open, soon).unwrap(), None);
        drop(held);
        let (open, mut slow) = std::io::pipe().unwrap();
        slow.write_all(b"a").unwrap();
        let late = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            slow.write_all(b"b").unwrap();
        });
        assert_eq!(piped(open, soon).unwrap(), Some("ab".to_owned()));
        late.join().unwrap();
        assert_eq!(piped(&b""[..], soon).unwrap(), Some(String::new()));
        assert_eq!(piped(&b"all"[..], None).unwrap(), Some("all".to_owned()));
        assert!(piped(&b"\xff"[..], None).is_err());
    }

    #[test]
    fn a_folder_is_named_from_here_and_on_another_machine_whole() {
        let dir = tempfile::tempdir().unwrap();
        let here = real(dir.path()).unwrap();
        let there = here.to_string_lossy();
        let folders = |all: &[&str]| parse(&args(all)).unwrap().whole_folders();
        assert_eq!(folders(&["--add-dir", &there, "go"]).unwrap(), [&*here]);
        assert_eq!(folders(&["--add-dir=src", "go"]).unwrap().len(), 1);
        assert!(folders(&["--add-dir", "no/such", "go"]).is_err());
        assert!(folders(&["--at", "box", "--add-dir", "src", "go"]).is_err());
        let far = ["--at", "box", "--add-dir", &there, "--add-dir", &there];
        assert_eq!(folders(&far).unwrap().len(), 2);
    }

    #[test]
    fn options_stand_anywhere_and_the_rest_is_the_prompt() {
        let asked = parse(&args(&[
            "fix",
            "--tier",
            "T3",
            "it",
            "--json",
            "--on=native",
            "--effort=low",
            "--mode",
            "plan",
            "--at",
            "any",
            "--within=8h",
            "--",
            "--now",
        ]))
        .unwrap();
        assert_eq!(
            asked,
            Asked {
                prompt: "fix it --now".into(),
                json: true,
                on: Some("native".into()),
                tier: Some("T3".into()),
                effort: Some("low".into()),
                mode: Some("plan".into()),
                at: Some("any".into()),
                within: Some(480),
                ..Asked::default()
            }
        );
        for wrong in ["--within=soon", "--within=0m", "--within=h"] {
            assert!(parse(&args(&["x", wrong])).is_err(), "{wrong}");
        }
        assert_eq!(parse(&args(&["--fast"])).unwrap_err().code, exit::USAGE);
        assert_eq!(
            parse(&args(&["x", "--tier"])).unwrap_err().code,
            exit::USAGE
        );
    }

    #[test]
    fn only_the_end_of_its_own_prompt_ends_it() {
        let mut watch = Watch::of("mine".into());
        let ended = |seq: u64, item: &str| json!({ "seq": seq, "at_ms": 1, "event": "ended", "said": [item], "how": "done" });
        assert!(watch.take(json!({ "item": "x", "text": "wo" })));
        assert!(watch.take(ended(3, "another")));
        assert!(watch.end.is_none());
        assert!(!watch.take(ended(4, "mine")));
        assert_eq!(watch.end, Some(End::Turn(TurnEnd::Done)));
    }

    #[test]
    fn it_is_over_when_no_member_is_at_work_and_no_wake_is_to_come() {
        let event = |seq: u64, body: Value| {
            let mut event = json!({ "seq": seq, "at_ms": 1 });
            let fields = event.as_object_mut().unwrap();
            fields.extend(body.as_object().unwrap().clone());
            event
        };
        let ended = |said: &str, how: &str| json!({ "event": "ended", "said": [said], "how": how });
        let child =
            |value: Value| json!({ "event": "told", "key": "child.c", "value": value, "text": "" });
        let said =
            |id: &str, by: Value| json!({ "event": "said", "id": id, "by": by, "content": [] });
        let later = json!({ "event": "later", "id": "w1", "due_ms": 5, "prompt": "look" });
        let read = |bodies: Vec<Value>| {
            let mut watch = Watch::of("mine".into());
            let events = bodies
                .into_iter()
                .zip(1..)
                .map(|(body, seq)| event(seq, body));
            let read = events.take_while(|event| watch.take(event.clone())).count();
            (read, watch.end, watch.is_between.load(Ordering::SeqCst))
        };
        let done = Some(End::Turn(TurnEnd::Done));
        let started = child(json!({ "outcome": "the parser" }));
        let answer = said("a", json!({ "is": "session", "session": "c" }));
        let both = vec![started.clone(), later.clone(), ended("mine", "done")];
        assert_eq!(read(both.clone()), (3, None, true));
        let woken = said("w1", json!({ "is": "harness" }));
        let rest = [
            woken.clone(),
            ended("w1", "done"),
            answer,
            ended("a", "done"),
        ];
        let whole = [both, rest.to_vec()].concat();
        assert_eq!(read(whole), (6, done.clone(), false));
        // A member that was ended says nothing more.
        let gone = vec![
            started,
            ended("mine", "done"),
            child(json!({ "gone": true })),
        ];
        assert_eq!(read(gone), (2, done, true));
        let failed = vec![later, ended("mine", "done"), woken, ended("w1", "stopped")];
        let stopped = Some(End::Turn(TurnEnd::Stopped));
        assert_eq!(read(failed), (3, stopped, false));
    }

    #[test]
    fn a_question_ends_it_only_when_the_work_waits_for_the_answer() {
        let asked = |stops: Value| {
            json!({ "seq": 2, "at_ms": 1, "event": "asked", "id": "q", "from": "s", "title": "Which?",
                    "why": [], "want": { "kind": "text" }, "undoable": false, "stops": stops })
        };
        let answered = json!({ "seq": 3, "at_ms": 1, "event": "answered", "ask": "q",
                               "by": { "is": "harness" }, "value": "a", "assumed": true });
        let done =
            json!({ "seq": 4, "at_ms": 1, "event": "ended", "said": ["mine"], "how": "done" });
        let end = |events: &[&Value]| {
            let mut watch = Watch::of("mine".into());
            let read = events.iter().take_while(|e| watch.take((**e).clone()));
            let read = read.count();
            (read, watch.end)
        };
        let which = || Some(End::Asked("Which?".to_owned()));
        let is_done = Some(End::Turn(TurnEnd::Done));
        let nothing = asked(serde_json::to_value(Stops::Nothing).unwrap());
        assert_eq!(end(&[&nothing, &done]), (1, is_done.clone()));
        let item = asked(serde_json::to_value(Stops::Item("i".into())).unwrap());
        assert_eq!(end(&[&item, &done]), (1, which()));
        assert_eq!(end(&[&item, &answered, &done]), (2, is_done));
        let all = asked(serde_json::to_value(Stops::All).unwrap());
        assert_eq!(end(&[&all, &done]), (0, which()));
    }
}
