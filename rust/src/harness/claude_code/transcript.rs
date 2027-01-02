//! Claude Code's own record of a session: one JSON line for each thing said, called or returned,
//! only ever appended to. The session's log points into it and copies nothing.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{self, BufRead as _, BufReader, Seek as _, SeekFrom};
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::model::env::Env;
use crate::model::paths::Home;
use crate::model::registry::Registry;
use crate::providers::keyed::models::Used;
use crate::session::block::Block;
use crate::session::event::{Author, Body, Counted, Event, Part, RunEnd, Stop};
use crate::session::ids::CallId;

/// Claude Code's directory name for a working directory: every character that is not a letter or
/// a digit becomes a dash.
#[must_use]
pub fn slug_of(path: &str) -> String {
    path.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

/// The file of session `uuid`, whichever account's folder it is in.
#[must_use]
pub fn find(home: &Home, env: &Env, cwd: &Path, uuid: &str) -> Option<PathBuf> {
    let (registry, _) = Registry::read(&home.registry(), cwd);
    let real = crate::model::spelling::real(cwd).unwrap_or_else(|_| cwd.to_owned());
    let slug = slug_of(&real.to_string_lossy());
    let name = format!("{uuid}.jsonl");
    let projects: Vec<PathBuf> =
        std::iter::once(crate::accounts::paths::default_login_dir(env).into())
            .chain(
                registry
                    .profiles
                    .iter()
                    .filter_map(|p| Some(PathBuf::from(&p.login.as_ref()?.dir))),
            )
            .map(|dir: PathBuf| dir.join("projects"))
            .collect();
    let direct = projects
        .iter()
        .map(|dir| dir.join(&slug).join(&name))
        .find(|file| file.is_file());
    // A long path's name is cut by rules of its own, so then every project is looked at.
    direct.or_else(|| {
        projects
            .iter()
            .filter_map(|dir| std::fs::read_dir(dir).ok())
            .flat_map(Iterator::flatten)
            .map(|dir| dir.path().join(&name))
            .find(|file| file.is_file())
    })
}

/// What a line that may say something holds. The last is a prompt handed to a running turn.
const SPEAKING: [&[u8]; 4] = [
    b"\"type\":\"assistant\"",
    b"\"type\":\"user\"",
    b"\"type\":\"queued_command\"",
    b"\"subtype\":\"local_command\"",
];

/// Reads whole lines as they are added.
#[derive(Debug)]
pub struct Lines {
    reader: BufReader<File>,
    at: u64,
}

/// A line, and where it is.
#[derive(Debug)]
pub struct Line {
    pub from: u64,
    pub len: u32,
    pub value: Value,
}

impl Lines {
    pub fn at(path: &Path, from: u64) -> io::Result<Self> {
        let mut reader = BufReader::with_capacity(64 * 1024, File::open(path)?);
        reader.seek(SeekFrom::Start(from))?;
        Ok(Self { reader, at: from })
    }

    /// The next whole line that may say something; `None` when there is none yet.
    pub fn next(&mut self) -> io::Result<Option<Line>> {
        loop {
            let mut line = Vec::new();
            let read = self.reader.read_until(b'\n', &mut line)?;
            if line.pop() != Some(b'\n') {
                if read > 0 {
                    self.reader.seek(SeekFrom::Start(self.at))?;
                }
                return Ok(None);
            }
            let from = self.at;
            self.at += read as u64;
            let Ok(len) = u32::try_from(line.len()) else {
                continue;
            };
            // Most lines are the program's own bookkeeping, some of them large.
            if !SPEAKING.iter().any(|what| says(&line, what)) {
                continue;
            }
            if let Ok(value) = serde_json::from_slice(&line) {
                return Ok(Some(Line { from, len, value }));
            }
        }
    }
}

fn says(line: &[u8], what: &[u8]) -> bool {
    line.windows(what.len()).any(|w| w == what)
}

fn text<'a>(line: &'a Value, key: &str) -> Option<&'a str> {
    line.get(key).and_then(Value::as_str)
}

fn is(line: &Value, key: &str) -> bool {
    line.get(key).and_then(Value::as_bool) == Some(true)
}

/// What its provider counted for the reply that a line is of. A reply of several lines says the same
/// on each of them.
fn counted(line: &Value) -> Option<Counted> {
    let tokens = Used::said(line.pointer("/message/usage")?);
    let model = line.pointer("/message/model")?.as_str()?.to_owned();
    (tokens.asked() > 0).then_some(Counted { model, tokens })
}

fn stop_of(line: &Value) -> Stop {
    let why = line.pointer("/message/stop_reason").and_then(Value::as_str);
    match why {
        Some("tool_use") => Stop::Calls,
        Some("max_tokens") => Stop::Length,
        Some("refusal") => Stop::Refused,
        Some("pause_turn") => Stop::Paused,
        Some("model_context_window_exceeded") => Stop::TooLong,
        _ => Stop::Done,
    }
}

fn reply(line: &Value, content: &Value) -> Option<Body> {
    let parts: Vec<Part> = serde_json::from_value(content.clone()).ok()?;
    // Some models put an empty line between thinking and calling.
    let is_empty = |part: &Part| matches!(part, Part::Text { text } if text.trim().is_empty());
    if parts.iter().all(is_empty) {
        return None;
    }
    Some(Body::Replied {
        id: line.pointer("/message/id")?.as_str()?.into(),
        upto: 0,
        parts,
        stop: stop_of(line),
        request: text(line, "requestId").map(Into::into),
        kept: None,
        used: counted(line).map(Box::new),
    })
}

/// What a line says, as the event it would be. `None`: nothing that happened in the talk, such as
/// a reminder the program added, or something of a subagent, which has a record of its own.
#[must_use]
pub fn meaning(line: &Value) -> Option<Body> {
    if is(line, "isSidechain") || is(line, "isMeta") {
        return None;
    }
    if let Some(queued) = line.get("attachment") {
        return handed_over(queued);
    }
    let content = line.pointer("/message/content")?;
    if is(line, "isCompactSummary") {
        return Some(Body::Folded {
            summary: content.as_str()?.to_owned(),
        });
    }
    match text(line, "type")? {
        // What an error says is in the end of the turn.
        "assistant" if is(line, "isApiErrorMessage") => None,
        "assistant" => reply(line, content),
        "user" => match content {
            Value::Array(blocks) => match blocks
                .iter()
                .find(|b| text(b, "type") == Some("tool_result"))
            {
                Some(result) => ran(result),
                None => said(
                    line,
                    blocks.iter().filter_map(|b| text(b, "text")).collect(),
                ),
            },
            Value::String(words) => said(line, vec![words]),
            _ => None,
        },
        _ => None,
    }
}

/// What the program writes for its own commands and for `!`, none of which the model answers.
const LOCAL: [&str; 5] = [
    "<command-name>",
    OUTPUT,
    "<local-command-caveat>",
    "<bash-input>",
    "<bash-stdout>",
];
/// How the outcome of one of its own commands begins.
const OUTPUT: &str = "<local-command-stdout>";
/// How a command that is a prompt of its own begins, such as a skill.
const COMMAND: &str = "<command-message>";
const INTERRUPTED: &str = "[Request interrupted by user";
/// What the editor and the program put before a prompt: the file that is open, the lines that are
/// marked, a reminder.
const ADDED: [&str; 4] = [
    "ide_opened_file",
    "ide_selection",
    "ide_diagnostics",
    "system-reminder",
];

/// A prompt without what was put before it.
fn typed(words: &str) -> &str {
    let start = words.trim_start();
    let after = ADDED.iter().find_map(|tag| {
        let added = start.strip_prefix(&format!("<{tag}>"))?;
        Some(added.split_once(&format!("</{tag}>"))?.1.trim_start())
    });
    after.map_or(words, typed)
}

fn said(line: &Value, words: Vec<&str>) -> Option<Body> {
    let words = words.into_iter().map(typed);
    let words: Vec<&str> = words.filter(|w| !w.is_empty()).collect();
    if words.is_empty()
        || words.iter().any(|w| w.starts_with(INTERRUPTED))
        || LOCAL
            .iter()
            .any(|kind| words.iter().any(|w| w.starts_with(kind)))
    {
        return None;
    }
    Some(Body::Said {
        id: text(line, "uuid")?.into(),
        by: author(line),
        content: words
            .into_iter()
            .map(|w| Block::text(command(w).unwrap_or_else(|| w.to_owned())))
            .collect(),
    })
}

fn author(line: &Value) -> Author {
    match line.pointer("/origin/kind").and_then(Value::as_str) {
        None | Some("human") => Author::Owner {
            at: "terminal".to_owned(),
        },
        Some(_) => Author::Harness,
    }
}

/// A command as it was typed.
fn command(words: &str) -> Option<String> {
    words.starts_with(COMMAND).then_some(())?;
    let part = |tag: &str| {
        let rest = words.split_once(&format!("<{tag}>"))?.1;
        Some(rest.split_once(&format!("</{tag}>"))?.0.trim())
    };
    let args = part("command-args").unwrap_or_default();
    Some(
        format!("{} {args}", part("command-name")?)
            .trim_end()
            .to_owned(),
    )
}

/// A prompt that a turn already under way was given.
fn handed_over(queued: &Value) -> Option<Body> {
    if text(queued, "type") != Some("queued_command") || is(queued, "isMeta") {
        return None;
    }
    let content: Vec<Block> = match queued.get("prompt")? {
        Value::String(words) => vec![Block::text(typed(words))],
        Value::Array(blocks) => blocks
            .iter()
            .filter_map(|b| text(b, "text"))
            .map(typed)
            .filter(|words| !words.is_empty())
            .map(Block::text)
            .collect(),
        _ => return None,
    };
    Some(Body::Said {
        id: text(queued, "source_uuid")?.into(),
        by: author(queued),
        content,
    })
}

/// The words of a line that has them.
fn words(line: &Value) -> &str {
    let content = line.pointer("/message/content");
    match content {
        Some(Value::Array(blocks)) => blocks.iter().find_map(|b| text(b, "text")),
        Some(content) => content.as_str(),
        None => None,
    }
    .unwrap_or_default()
}

/// Whether the person broke the turn off here.
#[must_use]
pub fn is_interrupted(line: &Value) -> bool {
    text(line, "type") == Some("user") && words(line).starts_with(INTERRUPTED)
}

/// Whether one of the program's own commands is over here.
#[must_use]
pub fn is_local_end(line: &Value) -> bool {
    let said = match text(line, "subtype") {
        Some("local_command") => text(line, "content").unwrap_or_default(),
        _ => words(line),
    };
    said.starts_with(OUTPUT)
}

/// When it was written, or now.
#[must_use]
pub fn at_ms(line: &Value) -> u64 {
    text(line, "timestamp")
        .and_then(crate::model::time::iso_ms)
        .map_or_else(
            || crate::model::time::now_ms().unsigned_abs(),
            crate::model::time::whole_ms,
        )
}

/// The calls that have no result yet.
#[derive(Debug, Default)]
pub struct Calls(Vec<(CallId, String, Value)>);

impl Calls {
    /// Take a line in; answers the call that it is the result of.
    pub fn take(&mut self, line: &Value) -> Vec<CallId> {
        let blocks = line.pointer("/message/content").and_then(Value::as_array);
        let mut over = Vec::new();
        for block in blocks.into_iter().flatten() {
            match text(block, "type") {
                Some("tool_use") => self.0.push((
                    text(block, "id").unwrap_or_default().into(),
                    text(block, "name").unwrap_or_default().to_owned(),
                    block.get("input").cloned().unwrap_or_default(),
                )),
                Some("tool_result") => {
                    over.push(text(block, "tool_use_id").unwrap_or_default().into());
                }
                _ => {}
            }
        }
        self.0.retain(|(id, ..)| !over.contains(id));
        over
    }

    /// The newest open call of `tool` with `input` that is none of `others`.
    #[must_use]
    pub fn find(&self, tool: &str, input: &Value, others: &[&CallId]) -> Option<CallId> {
        let mut open = self.0.iter().rev();
        let found =
            open.find(|(id, name, with)| name == tool && with == input && !others.contains(&id))?;
        Some(found.0.clone())
    }
}

/// The record of one of the session's agents.
#[must_use]
pub fn of_agent(record: &Path, agent: &str) -> PathBuf {
    record
        .with_extension("")
        .join("subagents")
        .join(format!("agent-{agent}.jsonl"))
}

/// The record of one session, read on from where its log points to last.
#[derive(Debug)]
pub struct Record {
    uuid: String,
    home: Home,
    env: Env,
    cwd: PathBuf,
    /// Its file, where that is known.
    file: Option<PathBuf>,
    lines: Option<Lines>,
    read_to: u64,
    /// The prompts that are in the log, by their names here, each with an event's number.
    pub known: HashMap<String, u64>,
}

impl Record {
    #[must_use]
    pub fn of(uuid: String, home: &Home, env: &Env, cwd: &Path, events: &[Event]) -> Self {
        let read_to = events
            .iter()
            .rev()
            .find_map(|event| match event.body {
                Body::Seen { from, len } => Some(from + u64::from(len) + 1),
                _ => None,
            })
            .unwrap_or(0);
        let known = events
            .iter()
            .filter_map(|event| match &event.body {
                Body::Said { id, .. } => Some((super::uuid_of(id.as_str()), event.seq)),
                _ => None,
            })
            .collect();
        Self {
            uuid,
            home: home.clone(),
            env: env.clone(),
            cwd: cwd.to_owned(),
            file: None,
            lines: None,
            read_to,
            known,
        }
    }

    #[must_use]
    pub fn uuid(&self) -> &str {
        &self.uuid
    }

    /// The same, in a file that may not be there yet.
    #[must_use]
    pub fn in_file(mut self, file: &Path) -> Self {
        self.file = Some(file.to_owned());
        self
    }

    #[must_use]
    pub fn path(&self) -> Option<PathBuf> {
        if let Some(file) = &self.file {
            return file.is_file().then(|| file.clone());
        }
        find(&self.home, &self.env, &self.cwd, &self.uuid)
    }

    #[must_use]
    pub const fn is_open(&self) -> bool {
        self.lines.is_some()
    }

    /// The next line that was added, once the file is there.
    pub fn next(&mut self) -> io::Result<Option<Line>> {
        if self.lines.is_none()
            && let Some(path) = self.path()
        {
            self.lines = Some(Lines::at(&path, self.read_to)?);
        }
        let Some(lines) = &mut self.lines else {
            return Ok(None);
        };
        let line = lines.next()?;
        if let Some(line) = &line {
            self.read_to = line.from + u64::from(line.len) + 1;
        }
        Ok(line)
    }
}

/// What Claude Code writes as the result of a call that was refused, and of one that was stopped.
const REFUSED: &str = "The user doesn't want to proceed with this tool use";
const STOPPED: &str = "stopped while running";

fn ran(result: &Value) -> Option<Body> {
    let words = match result.get("content") {
        Some(Value::String(words)) => words.clone(),
        Some(Value::Array(blocks)) => blocks
            .iter()
            .map(|b| match text(b, "type") {
                Some("text") => text(b, "text").unwrap_or_default().to_owned(),
                other => format!("[{}]", other.unwrap_or("something")),
            })
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    };
    let how = if !is(result, "is_error") {
        RunEnd::Ok
    } else if words.contains(STOPPED) {
        RunEnd::Stopped
    } else if words.starts_with(REFUSED) {
        RunEnd::Denied(String::new())
    } else {
        let exit = words
            .strip_prefix("Exit code ")
            .and_then(|rest| rest.split_whitespace().next()?.parse().ok());
        RunEnd::Failed { exit }
    };
    Some(Body::Ran {
        call: text(result, "tool_use_id")?.into(),
        how,
        shown: if words.is_empty() {
            vec![]
        } else {
            vec![Block::text(words)]
        },
        full: None,
        touched: vec![],
    })
}

/// Whether one of `uuids` was read: as a line of its own, or handed to a running turn.
pub fn holds(path: &Path, uuids: &HashSet<String>) -> io::Result<bool> {
    let mut reader = BufReader::new(File::open(path)?);
    let mut line = Vec::new();
    while reader.read_until(b'\n', &mut line)? > 0 {
        if uuids.iter().any(|uuid| says(&line, uuid.as_bytes()))
            && (says(&line, b"\"type\":\"user\"") || says(&line, b"\"type\":\"queued_command\""))
        {
            return Ok(true);
        }
        line.clear();
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;

    use serde_json::json;

    use super::*;

    fn line(more: &Value) -> Value {
        let mut line = json!({"uuid":"u1","isSidechain":false,"requestId":"r1"});
        for (key, value) in more.as_object().unwrap() {
            line[key] = value.clone();
        }
        line
    }

    fn result(content: &str, is_error: bool) -> RunEnd {
        let block =
            json!({"type":"tool_result","tool_use_id":"c","content":content,"is_error":is_error});
        match meaning(&line(
            &json!({"type":"user","message":{"role":"user","content":[block]}}),
        )) {
            Some(Body::Ran { how, .. }) => how,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_line_is_the_event_it_stands_for() {
        let reply = json!({"type":"assistant","message":{"id":"m1","stop_reason":"tool_use","content":[
            {"type":"tool_use","id":"c","name":"Bash","input":{"command":"ls"}}]}});
        let Some(Body::Replied {
            id,
            parts,
            stop,
            request,
            ..
        }) = meaning(&line(&reply))
        else {
            panic!("a reply");
        };
        assert_eq!((id.as_str(), stop), ("m1", Stop::Calls));
        assert_eq!(request, Some("r1".into()));
        assert_eq!(
            crate::session::event::calls(&parts).next().unwrap().name,
            "Bash"
        );
        assert_eq!(result("fine", false), RunEnd::Ok);
        assert_eq!(
            result("Exit code 2\nno", true),
            RunEnd::Failed { exit: Some(2) }
        );
        assert_eq!(
            result(&format!("{REFUSED}."), true),
            RunEnd::Denied(String::new())
        );
        assert_eq!(
            result(&format!("{REFUSED}. It was {STOPPED}."), true),
            RunEnd::Stopped
        );
        let typed = json!({"type":"user","message":{"content":"hi"},"origin":{"kind":"human"}});
        assert!(matches!(
            meaning(&line(&typed)),
            Some(Body::Said {
                by: Author::Owner { .. },
                ..
            })
        ));
        for more in [
            json!({"type":"user","isMeta":true,"message":{"content":"hi"}}),
            json!({"type":"user","isSidechain":true,"message":{"content":"hi"}}),
            json!({"type":"user","message":{"content":[{"type":"text","text":"[Request interrupted by user]"}]}}),
            json!({"type":"assistant","message":{"id":"m","content":[{"type":"text","text":"\n\n"}]}}),
            json!({"type":"assistant","isApiErrorMessage":true,"message":{"id":"m","content":[]}}),
        ] {
            assert_eq!(meaning(&line(&more)), None, "{more}");
        }
    }

    #[test]
    fn what_the_program_did_for_itself_is_no_prompt_and_a_command_reads_as_it_was_typed() {
        let typed =
            |words: &str| meaning(&line(&json!({"type":"user","message":{"content":words}})));
        for own in [
            "<command-name>/effort</command-name>",
            "<local-command-stdout>Set</local-command-stdout>",
            "<bash-input>ls</bash-input>",
        ] {
            assert_eq!(typed(own), None, "{own}");
        }
        let skill = "<command-message>plan</command-message>\n<command-name>/plan</command-name>\n<command-args>the deck</command-args>";
        let Some(Body::Said { content, .. }) = typed(skill) else {
            panic!("a prompt");
        };
        assert_eq!(content, [Block::text("/plan the deck")]);
        let queued = |more: &Value| {
            let mut queued =
                json!({"type":"queued_command","prompt":"and blue","source_uuid":"s1"});
            queued
                .as_object_mut()
                .unwrap()
                .extend(more.as_object().unwrap().clone());
            meaning(&json!({"type":"attachment","uuid":"a1","attachment":queued}))
        };
        let Some(Body::Said { id, by, .. }) = queued(&json!({})) else {
            panic!("a prompt");
        };
        assert_eq!(id.as_str(), "s1");
        assert!(matches!(by, Author::Owner { .. }));
        assert!(matches!(
            queued(&json!({"origin":{"kind":"task-notification"}})),
            Some(Body::Said {
                by: Author::Harness,
                ..
            })
        ));
        assert_eq!(queued(&json!({"isMeta":true})), None);
        assert!(is_interrupted(&line(
            &json!({"type":"user","message":{"content":[
            {"type":"text","text":"[Request interrupted by user for tool use]"}]}})
        )));
    }

    #[test]
    fn what_the_editor_puts_before_a_prompt_is_not_what_was_said() {
        let said = |content: &Value| {
            let line = line(&json!({"type":"user","message":{"content":content}}));
            meaning(&line).map(|body| match body {
                Body::Said { content, .. } => content,
                other => panic!("{other:?}"),
            })
        };
        let open = "<ide_opened_file>The user opened a.rs.</ide_opened_file>";
        let marked = "<ide_selection>lines 1 to 2:\nlet a;</ide_selection>\n";
        let text = |words: &str| json!({"type":"text","text":words});
        let whole = Some(vec![Block::text("fix it")]);
        assert_eq!(said(&json!([text(open), text("fix it")])), whole);
        assert_eq!(said(&json!(format!("{open}\n{marked}fix it"))), whole);
        assert_eq!(said(&json!([text(open)])), None);
        for own in [
            "what is <ide_selection>?",
            "<ide_selection> never ends",
            " a",
        ] {
            assert_eq!(said(&json!(own)), Some(vec![Block::text(own)]));
        }
        let queued =
            json!({"type":"queued_command","prompt":format!("{open}and blue"),"source_uuid":"s1"});
        let Some(Body::Said { content, .. }) = meaning(&json!({"attachment":queued})) else {
            panic!("a prompt");
        };
        assert_eq!(content, [Block::text("and blue")]);
    }

    #[test]
    fn an_open_call_is_found_by_what_it_is_until_its_result() {
        let mut calls = Calls::default();
        let call = |id: &str| json!({"message":{"content":[{"type":"tool_use","id":id,"name":"Bash","input":{"command":"ls"}}]}});
        calls.take(&call("c1"));
        calls.take(&call("c2"));
        let ls = json!({"command":"ls"});
        assert_eq!(calls.find("Bash", &ls, &[]), Some("c2".into()));
        assert_eq!(calls.find("Bash", &ls, &[&"c2".into()]), Some("c1".into()));
        assert_eq!(calls.find("Bash", &json!({"command":"rm"}), &[]), None);
        let over =
            calls.take(&json!({"message":{"content":[{"type":"tool_result","tool_use_id":"c2"}]}}));
        assert_eq!(over, ["c2".into()]);
        assert_eq!(calls.find("Bash", &ls, &[]), Some("c1".into()));
    }

    #[test]
    fn lines_are_read_whole_and_from_where_the_log_points() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.jsonl");
        let mut file = File::create(&path).unwrap();
        writeln!(file, r#"{{"type":"mode"}}"#).unwrap();
        writeln!(file, r#"{{"type":"user","uuid":"a"}}"#).unwrap();
        write!(file, r#"{{"type":"user","#).unwrap();
        let mut lines = Lines::at(&path, 0).unwrap();
        let first = lines.next().unwrap().unwrap();
        assert_eq!(first.value["uuid"], "a");
        assert!(lines.next().unwrap().is_none(), "half a line is none");
        writeln!(file, r#""uuid":"b"}}"#).unwrap();
        let second = lines.next().unwrap().unwrap();
        assert_eq!(second.value["uuid"], "b");
        let again = Lines::at(&path, second.from)
            .unwrap()
            .next()
            .unwrap()
            .unwrap();
        assert_eq!((again.from, again.len), (second.from, second.len));
        assert!(holds(&path, &["b".to_owned()].into()).unwrap());
        assert!(!holds(&path, &["z".to_owned()].into()).unwrap());
    }
}
