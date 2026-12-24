//! Claude Code's own record of a session: one JSON line for each thing said, called or returned,
//! only ever appended to. The session's log points into it and copies nothing.

use std::collections::HashSet;
use std::fs::File;
use std::io::{self, BufRead as _, BufReader, Seek as _, SeekFrom};
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::model::env::Env;
use crate::model::paths::Home;
use crate::model::registry::Registry;
use crate::session::block::Block;
use crate::session::event::{Author, Body, Part, RunEnd, Stop};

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
    let real = cwd.canonicalize().unwrap_or_else(|_| cwd.to_owned());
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
            if !says(&line, b"\"type\":\"assistant\"") && !says(&line, b"\"type\":\"user\"") {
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

/// What a line says, as the event it would be. `None`: nothing that happened in the talk, such as
/// a reminder the program added, or something of a subagent, which has a record of its own.
#[must_use]
pub fn meaning(line: &Value) -> Option<Body> {
    if is(line, "isSidechain") || is(line, "isMeta") {
        return None;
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
        "assistant" => {
            let parts: Vec<Part> = serde_json::from_value(content.clone()).ok()?;
            // Some models put an empty line between thinking and calling.
            if parts
                .iter()
                .all(|p| matches!(p, Part::Text { text } if text.trim().is_empty()))
            {
                return None;
            }
            let stop = match line.pointer("/message/stop_reason").and_then(Value::as_str) {
                Some("tool_use") => Stop::Calls,
                Some("max_tokens") => Stop::Length,
                Some("refusal") => Stop::Refused,
                Some("pause_turn") => Stop::Paused,
                Some("model_context_window_exceeded") => Stop::TooLong,
                _ => Stop::Done,
            };
            Some(Body::Replied {
                id: line.pointer("/message/id")?.as_str()?.into(),
                upto: 0,
                parts,
                stop,
                request: text(line, "requestId").map(Into::into),
                kept: None,
            })
        }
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

fn said(line: &Value, words: Vec<&str>) -> Option<Body> {
    let by = match line.pointer("/origin/kind").and_then(Value::as_str) {
        None | Some("human") => Author::Owner {
            at: "terminal".to_owned(),
        },
        Some(_) => Author::Harness,
    };
    if words.is_empty()
        || words
            .iter()
            .any(|w| w.starts_with("[Request interrupted by user"))
    {
        return None;
    }
    Some(Body::Said {
        id: text(line, "uuid")?.into(),
        by,
        content: words.into_iter().map(Block::text).collect(),
    })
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
