//! `cdeck run "<prompt>"`: one prompt to a session, its answer on standard output. The session
//! is one like any other: it can be watched and answered elsewhere meanwhile, and gone on with
//! afterwards.

use std::io::{IsTerminal as _, Write as _};
use std::time::Duration;

use serde_json::{Value, json};

use crate::model::api::Client;
use crate::model::cli::{self, CliError, Outcome, Parsed, exit};
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::session::ask::{Ask, Stops};
use crate::session::block::{Block, say_all};
use crate::session::event::{Body, Event, Fault, Part, RunEnd, TurnEnd};
use crate::session::ids::{AskId, ItemId};
use crate::session::options::{EFFORT, MODE, TIER};
use crate::session::talk::Talk;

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
    profile: Option<String>,
    resume: Option<String>,
    /// The machine to open it on: its name, or `any` for the one with the most room.
    at: Option<String>,
    /// The container image to work in.
    image: Option<String>,
}

fn parse(args: &[String]) -> Result<Asked, CliError> {
    let mut asked = Asked::default();
    let mut words: Vec<&str> = Vec::new();
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        let (name, inline) = match arg.split_once('=') {
            Some((name, value)) if name.starts_with("--") => (name, Some(value.to_owned())),
            _ => (arg.as_str(), None),
        };
        let into = match name {
            "--" => {
                words.extend(rest.map(String::as_str));
                break;
            }
            "--json" => {
                asked.json = true;
                continue;
            }
            "--on" => &mut asked.on,
            "--tier" => &mut asked.tier,
            "--effort" => &mut asked.effort,
            "--mode" => &mut asked.mode,
            "--profile" => &mut asked.profile,
            "--resume" => &mut asked.resume,
            "--in" => &mut asked.image,
            "--at" => &mut asked.at,
            flag if flag.starts_with("--") => {
                return Err(CliError::usage(format!("`cdeck run` has no {flag}."))
                    .with_hint("`cdeck help run` lists its options."));
            }
            word => {
                words.push(word);
                continue;
            }
        };
        let value = inline.or_else(|| rest.next().cloned());
        *into = Some(
            value
                .filter(|v| !v.is_empty())
                .ok_or_else(|| CliError::usage(format!("{name} needs a value.")))?,
        );
    }
    asked.prompt = words.join(" ");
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
        item: talk.say(&[Block::text(&asked.prompt)])?,
        json: asked.json,
        steps: std::io::stderr().is_terminal() && !asked.json && !parsed.flag("quiet"),
        open: vec![],
        end: None,
    };
    stop_on_ctrl_c(talk.clone());
    if watch.steps
        && let Ok(Some(waits)) = talk.waits()
    {
        cli::info(&waits);
    }
    talk.follow(&mut |value| watch.take(value))?;
    if watch.steps {
        cli::info(&format!("Go on with it: cdeck run --resume {name} \"…\""));
    }
    match watch.end {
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

/// All that is piped in. `None`: whoever started this left the pipe open and sent nothing for
/// `patience`, as schedulers and editors do; without one it is waited for.
fn piped(
    mut from: impl std::io::Read + Send + 'static,
    patience: Option<Duration>,
) -> std::io::Result<Option<String>> {
    let (say, hear) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut all = vec![0; 1];
        let read = from.read(&mut all).and_then(|n| {
            all.truncate(n);
            let _ = say.send(None);
            if n > 0 {
                from.read_to_end(&mut all)?;
            }
            Ok(all)
        });
        let _ = say.send(Some(read));
    });
    let first = match patience {
        Some(patience) => match hear.recv_timeout(patience) {
            Ok(first) => first,
            Err(_) => return Ok(None),
        },
        None => None,
    };
    let read = first.or_else(|| hear.iter().flatten().next());
    let bytes = read.unwrap_or_else(|| Err(std::io::Error::other("the input was not read")))?;
    String::from_utf8(bytes)
        .map(Some)
        .map_err(|_| std::io::Error::other("what was piped in is not text"))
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

/// The options that were given.
fn set(all: &[(&str, &Option<String>)]) -> Value {
    all.iter()
        .filter_map(|(key, word)| Some(((*key).to_owned(), json!(word.as_ref()?))))
        .collect()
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
        let values = set(&[
            (TIER, &asked.tier),
            (EFFORT, &asked.effort),
            (MODE, &asked.mode),
        ]);
        if values.as_object().is_some_and(|values| !values.is_empty()) {
            talk.set(&values)?;
        }
        return Ok(talk);
    }
    let cwd = std::env::current_dir()?;
    let open = json!({
        "cwd": cwd, "harness": asked.on, "tier": asked.tier, "profile": asked.profile,
        "at": asked.at, "image": asked.image, "set": set(&[(EFFORT, &asked.effort), (MODE, &asked.mode)]),
    });
    Ok(Talk::open(home, AT, open)?)
}

/// Ctrl-C ends the turn and lets its end be read; a second one leaves at once.
fn stop_on_ctrl_c(talk: Talk) {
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
        if talk.stop().is_ok() && runtime.block_on(tokio::signal::ctrl_c()).is_err() {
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
    end: Option<End>,
}

impl Watch {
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
        if let Some(how) = event.body.end_of(&self.item) {
            self.end = Some(match self.open.pop() {
                Some((_, title)) if *how == TurnEnd::Done => End::Asked(title),
                _ => End::Turn(how.clone()),
            });
        }
        match event.body {
            Body::Replied { parts, .. } => self.reply(&parts),
            Body::Shown { id, blocks, .. } if id == self.item && !self.json => {
                cli::out(&say_all(&blocks));
            }
            Body::Asked(ask) => self.asked(ask),
            Body::Answered { ask, .. } => self.open.retain(|(id, _)| *id != ask),
            Body::Ran { how, shown, .. } if self.steps && how != RunEnd::Ok => warn_of(&shown),
            // Ended from elsewhere: no word of the turn's end follows.
            Body::Closed => self.end = Some(End::Closed),
            _ => {}
        }
        self.end.is_none()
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
        let mut watch = Watch {
            item: "i".into(),
            json: false,
            steps: false,
            open: vec![],
            end: None,
        };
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
                ..Asked::default()
            }
        );
        assert_eq!(parse(&args(&["--fast"])).unwrap_err().code, exit::USAGE);
        assert_eq!(
            parse(&args(&["x", "--tier"])).unwrap_err().code,
            exit::USAGE
        );
    }

    #[test]
    fn only_the_end_of_its_own_prompt_ends_it() {
        let mut watch = Watch {
            item: "mine".into(),
            json: false,
            steps: false,
            open: vec![],
            end: None,
        };
        let ended = |seq: u64, item: &str| json!({ "seq": seq, "at_ms": 1, "event": "ended", "said": [item], "how": "done" });
        assert!(watch.take(json!({ "item": "x", "text": "wo" })));
        assert!(watch.take(ended(3, "another")));
        assert!(watch.end.is_none());
        assert!(!watch.take(ended(4, "mine")));
        assert_eq!(watch.end, Some(End::Turn(TurnEnd::Done)));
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
            let mut watch = Watch {
                item: "mine".into(),
                json: false,
                steps: false,
                open: vec![],
                end: None,
            };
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
