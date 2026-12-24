//! `cdeck run "<prompt>"`: one prompt to a session, its answer on standard output. The session
//! is one like any other: it can be watched and answered elsewhere meanwhile, and gone on with
//! afterwards.

use std::io::{IsTerminal as _, Write as _};
use std::time::Duration;

use serde_json::{Value, json};

use crate::model::api::{Client, ErrorKind};
use crate::model::cli::{self, CliError, Outcome, Parsed, exit};
use crate::model::env::Env;
use crate::session::block::{Block, say_all};
use crate::session::event::{Body, Event, Fault, Part, TurnEnd};
use crate::session::ids::{ItemId, SessionId};

/// The session waits for an answer that nobody here can give.
const WAITING: i32 = 3;
/// How long the first of what is piped in may take when there is a prompt without it.
const FIRST: Duration = Duration::from_secs(3);
/// How long the daemon may take to start.
const START: Duration = Duration::from_secs(15);
/// How long a daemon that went away in the middle may take to come back.
const AWAY: Duration = Duration::from_secs(600);

#[derive(Debug, Default, PartialEq, Eq)]
struct Asked {
    prompt: String,
    json: bool,
    on: Option<String>,
    tier: Option<String>,
    profile: Option<String>,
    resume: Option<String>,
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
            "--profile" => &mut asked.profile,
            "--resume" => &mut asked.resume,
            "--in" => &mut asked.image,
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
    let client = Client::connect(&home)?;
    let (id, after) = session(&client, &asked)?;
    let item = ItemId::fresh();
    client.post(
        &format!("sessions/{id}/orders"),
        &json!({
            "id": item, "at": "terminal", "do": "say",
            "content": [Block::text(&asked.prompt)],
        }),
    )?;
    stop_on_ctrl_c(&home, &id);
    let mut watch = Watch {
        item,
        seq: after,
        json: asked.json,
        steps: std::io::stderr().is_terminal() && !asked.json && !parsed.flag("quiet"),
        end: None,
    };
    let mut away = None;
    while watch.end.is_none() {
        let path = format!("sessions/{id}/events?after={}", watch.seq);
        let before = watch.seq;
        let followed =
            Client::connect(&home).and_then(|c| c.follow(&path, |value| watch.take(value)));
        if let Err(error) = followed
            && error.kind != ErrorKind::Upstream
        {
            return Err(error.into());
        }
        if watch.end.is_some() {
            break;
        }
        // The daemon restarts: the session goes on, and is read on from where this was.
        if watch.seq > before {
            away = None;
        }
        let since = *away.get_or_insert_with(std::time::Instant::now);
        if since.elapsed() > AWAY {
            return Err(CliError::new(exit::NETWORK, "The cdeck daemon went away.")
                .with_hint(format!("The session is {id}.")));
        }
        std::thread::sleep(Duration::from_millis(300));
    }
    if watch.steps {
        cli::info(&format!("Go on with it: cdeck run --resume {id} \"…\""));
    }
    match watch.end {
        Some(End::Turn(TurnEnd::Done)) | None => Ok(exit::OK),
        Some(End::Turn(TurnEnd::Stopped)) => Ok(exit::INTERRUPTED),
        Some(End::Turn(TurnEnd::Failed(fault))) => Err(failed(fault)),
        Some(End::Turn(other)) => Err(CliError::internal(format!(
            "The turn ended: {}",
            word_of(&other)
        ))),
        Some(End::Asked(title)) => Err(CliError::new(
            WAITING,
            format!("It waits for an answer: {title}"),
        )
        .with_hint(format!("The session is {id}; answer it in `cdeck open`."))),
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

/// Open the session, or find the one to go on with; and the last event it has.
fn session(client: &Client, asked: &Asked) -> Result<(SessionId, u64), CliError> {
    if let Some(id) = &asked.resume {
        let id = SessionId::from(id.as_str());
        if !id.is_safe() {
            return Err(CliError::usage(format!("{id} is no session's id.")));
        }
        let shown = client.get(&format!("sessions/{id}"))?;
        let seq = shown
            .pointer("/now/seq")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        return Ok((id, seq));
    }
    let id = SessionId::fresh();
    let cwd = std::env::current_dir()?;
    client.post(
        "sessions",
        &json!({
            "id": id, "cwd": cwd, "harness": asked.on, "tier": asked.tier, "profile": asked.profile,
            "image": asked.image,
        }),
    )?;
    Ok((id, 0))
}

/// Ctrl-C ends the turn and lets its end be read; a second one leaves at once.
fn stop_on_ctrl_c(home: &crate::model::paths::Home, id: &SessionId) {
    let (home, id) = (home.clone(), id.clone());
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
        let stop = json!({ "id": ItemId::fresh(), "at": "terminal", "do": "stop" });
        let told = Client::connect(&home)
            .and_then(|client| client.post(&format!("sessions/{id}/orders"), &stop));
        if told.is_ok() && runtime.block_on(tokio::signal::ctrl_c()).is_err() {
            return;
        }
        std::process::exit(exit::INTERRUPTED);
    });
}

#[derive(Debug, PartialEq)]
enum End {
    Turn(TurnEnd),
    Asked(String),
}

/// Reads the session's events and shows them as they come.
struct Watch {
    item: ItemId,
    seq: u64,
    json: bool,
    /// Whether what it does is shown on standard error.
    steps: bool,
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
            let mut out = std::io::stdout();
            let _ = writeln!(out, "{value}");
            let _ = out.flush();
        }
        let Ok(event) = serde_json::from_value::<Event>(value) else {
            return true;
        };
        self.seq = event.seq;
        match event.body {
            Body::Replied { parts, .. } => self.reply(&parts),
            Body::Asked(ask) => self.end = Some(End::Asked(ask.title)),
            Body::Ended { said, how } if said.contains(&self.item) => {
                self.end = Some(End::Turn(how));
            }
            Body::Ran { how, shown, .. }
                if self.steps && how != crate::session::event::RunEnd::Ok =>
            {
                let text = say_all(&shown);
                cli::warn(text.lines().last().unwrap_or("it failed"));
            }
            _ => {}
        }
        self.end.is_none()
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

/// A call in one line: the tool, and the first words of what it was given.
fn step(name: &str, input: &Value) -> String {
    let said = [
        "run",
        "command",
        "path",
        "file_path",
        "pattern",
        "url",
        "query",
        "outcome",
        "question",
        "description",
    ]
    .iter()
    .find_map(|key| input.get(key).and_then(Value::as_str))
    .map_or_else(|| input.to_string(), str::to_owned);
    let line = said.lines().next().unwrap_or_default();
    let cut: String = line.chars().take(100).collect();
    format!("{name} {cut}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(all: &[&str]) -> Vec<String> {
        all.iter().map(|a| (*a).to_owned()).collect()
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
            seq: 0,
            json: false,
            steps: false,
            end: None,
        };
        let ended = |seq: u64, item: &str| json!({ "seq": seq, "at_ms": 1, "event": "ended", "said": [item], "how": "done" });
        assert!(watch.take(json!({ "item": "x", "text": "wo" })));
        assert!(watch.take(ended(3, "another")));
        assert_eq!((watch.seq, watch.end.is_none()), (3, true));
        assert!(!watch.take(ended(4, "mine")));
        assert_eq!(watch.end, Some(End::Turn(TurnEnd::Done)));
    }
}
