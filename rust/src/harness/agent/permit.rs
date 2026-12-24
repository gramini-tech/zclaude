//! What the agent asks for, judged as our own tool calls are: a call's permission, a file read,
//! a file written. The gate asks the person where it would for us; as that waits, it runs in a
//! thread of its own, and what comes back is how the agent is to be answered.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::model::proc::sh_quote;
use crate::native::files;
use crate::native::gate::act::{self, Act, Kind};
use crate::native::tools::{Cx, Done, resolve, shown_path};
use crate::session::ids::CallId;

/// JSON-RPC error code for what went wrong at this end.
pub(super) const INTERNAL: i64 = -32603;
/// Why a command of the agent's runs outside our fence: it has its own tools.
const OUTSIDE: &str = "the agent runs it with its own tools, which our fence does not hold";
/// The hooks and rules know a command as this tool.
const RUN: &str = if cfg!(windows) { "PowerShell" } else { "Bash" };

/// What a permission request offers, by the kind of option to answer with. Only a once-only
/// allow is ever chosen: one kept for longer would outlive what was asked of the person.
const ONCE: &str = "allow_once";
const REJECT: [&str; 2] = ["reject_once", "reject_always"];

/// What the lead has to know to answer what the agent asked.
pub(super) struct Held {
    /// The agent's request id, as it is answered.
    pub id: Value,
    /// The call a permission is for.
    pub call: Option<CallId>,
    /// What the agent offers: each option's id and its kind.
    pub options: Vec<(String, String)>,
}

/// How the agent is to be answered.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Ruled {
    /// The call may go on.
    Permit { call: CallId },
    /// A file's text, as asked.
    Read { content: String },
    /// A file was written.
    Written,
    /// There is no such file.
    Missing { what: String },
}

/// What the agent asked for, read from its request.
pub(super) enum Ask {
    Permission {
        call: CallId,
        acts: Vec<Act>,
    },
    Read {
        at: PathBuf,
        line: Option<u64>,
        limit: Option<u64>,
    },
    Write {
        at: PathBuf,
        content: String,
    },
}

/// A request as read.
pub(super) struct Asked {
    pub ask: Ask,
    /// The call a permission is for.
    pub call: Option<CallId>,
    /// What the agent offers to answer with: each option's id and its kind.
    pub options: Vec<(String, String)>,
}

impl Ask {
    /// Read the agent's request. `known` is what the turn heard of the call already, for a
    /// request that says only its id. `Err` where this harness serves no such request.
    pub fn of(
        method: &str,
        params: &Value,
        known: Option<&Value>,
        cwd: &Path,
    ) -> Result<Asked, ()> {
        match method {
            "session/request_permission" => Self::permission(params, known, cwd),
            "fs/read_text_file" => {
                let path = text(params, "/path")?;
                Ok(Asked {
                    ask: Ask::Read {
                        at: act::real(&resolve(cwd, path)),
                        line: params.get("line").and_then(Value::as_u64),
                        limit: params.get("limit").and_then(Value::as_u64),
                    },
                    call: None,
                    options: Vec::new(),
                })
            }
            "fs/write_text_file" => {
                let path = text(params, "/path")?;
                let content = text(params, "/content")?.to_owned();
                Ok(Asked {
                    ask: Ask::Write {
                        at: act::real(&resolve(cwd, path)),
                        content,
                    },
                    call: None,
                    options: Vec::new(),
                })
            }
            _ => Err(()),
        }
    }

    fn permission(params: &Value, known: Option<&Value>, cwd: &Path) -> Result<Asked, ()> {
        let given = params
            .get("toolCall")
            .filter(|call| call.is_object())
            .ok_or(())?;
        let mut seen = known.cloned().unwrap_or_else(Value::default);
        overlay(&mut seen, given);
        let call = CallId::from(text(&seen, "/toolCallId")?);
        let options: Vec<(String, String)> = params
            .get("options")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|option| {
                Some((
                    option.get("optionId")?.as_str()?.to_owned(),
                    option.get("kind")?.as_str()?.to_owned(),
                ))
            })
            .collect();
        let acts = acts_of(&seen, cwd);
        Ok(Asked {
            ask: Ask::Permission {
                call: call.clone(),
                acts,
            },
            call: Some(call),
            options,
        })
    }

    /// Judge it through the gate and do what is allowed. Blocking: the person may be asked.
    pub fn judge(self, cx: &Cx) -> Result<Ruled, Done> {
        match self {
            Ask::Permission { call, acts } => {
                cx.gate.foreign(&acts, Some(&call), cx)?;
                Ok(Ruled::Permit { call })
            }
            Ask::Read { at, line, limit } => {
                let call = CallId::fresh();
                let read = read_act(&at);
                cx.gate
                    .foreign(std::slice::from_ref(&read), Some(&call), cx)?;
                read_text(&at, line, limit)
            }
            Ask::Write { at, content } => {
                let call = CallId::fresh();
                let write = write_act(&at, &content);
                cx.gate
                    .foreign(std::slice::from_ref(&write), Some(&call), cx)?;
                let text = files::Text::of(content.as_bytes())
                    .ok_or_else(|| Done::failed(format!("{} is not text.", at.display())))?;
                files::write(&at, &text.bytes()).map_err(|error| {
                    Done::failed(format!("{} could not be written: {error}", at.display()))
                })?;
                Ok(Ruled::Written)
            }
        }
    }
}

fn text<'a>(at: &'a Value, pointer: &str) -> Result<&'a str, ()> {
    at.pointer(pointer).and_then(Value::as_str).ok_or(())
}

fn read_text(at: &Path, line: Option<u64>, limit: Option<u64>) -> Result<Ruled, Done> {
    let bytes = match std::fs::read(at) {
        Ok(bytes) => bytes,
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) =>
        {
            return Ok(Ruled::Missing {
                what: format!("{} is not there.", at.display()),
            });
        }
        Err(error) => {
            return Err(Done::failed(format!(
                "{} could not be read: {error}",
                at.display()
            )));
        }
    };
    let text = files::Text::of(&bytes)
        .ok_or_else(|| Done::failed(format!("{} is not text.", at.display())))?;
    let skip = usize::try_from(line.unwrap_or(1).max(1) - 1).unwrap_or(usize::MAX);
    let take = limit
        .and_then(|limit| usize::try_from(limit).ok())
        .unwrap_or(usize::MAX);
    let content: String = text
        .text
        .split_inclusive('\n')
        .skip(skip)
        .take(take)
        .collect();
    Ok(Ruled::Read { content })
}

/// The agent's answer when the call is allowed.
pub(super) fn allowed(options: &[(String, String)]) -> Option<Value> {
    pick(options, &[ONCE])
        .map(|option| json!({ "outcome": { "outcome": "selected", "optionId": option } }))
}

/// The agent's answer when the call is refused: by its own once-only refusal where it has one.
pub(super) fn refused(options: &[(String, String)]) -> Value {
    match pick(options, &REJECT) {
        Some(option) => json!({ "outcome": { "outcome": "selected", "optionId": option } }),
        None => json!({ "outcome": { "outcome": "cancelled" } }),
    }
}

/// The first option of one of these kinds.
fn pick(options: &[(String, String)], kinds: &[&str]) -> Option<String> {
    options
        .iter()
        .find(|(_, kind)| kinds.contains(&kind.as_str()))
        .map(|(id, _)| id.clone())
}

fn read_act(at: &Path) -> Act {
    Act {
        tool: "Read".to_owned(),
        input: json!({ "file_path": at.to_string_lossy() }),
        kind: Kind::Read(at.to_path_buf()),
        part: 0,
    }
}

fn write_act(at: &Path, content: &str) -> Act {
    Act {
        tool: "Write".to_owned(),
        input: json!({ "file_path": at.to_string_lossy(), "content": content }),
        kind: Kind::Write(at.to_path_buf()),
        part: 0,
    }
}

/// What a call does, in the words the gate's rules and hooks are written in. A call that names
/// files acts on each. One that names none, or whose kind is not known here, is asked about as
/// a whole: what it does is known only to who made it.
#[must_use]
pub(super) fn acts_of(call: &Value, cwd: &Path) -> Vec<Act> {
    let kind = call.get("kind").and_then(Value::as_str);
    let name = call
        .get("name")
        .or_else(|| call.get("title"))
        .and_then(Value::as_str)
        .unwrap_or("tool");
    let input = call.get("rawInput").cloned().unwrap_or_else(|| json!({}));
    let mut files: Vec<PathBuf> = call
        .get("locations")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|place| place.get("path").and_then(Value::as_str))
        .map(|path| act::real(&resolve(cwd, path)))
        .collect();
    if files.is_empty()
        && let Some(path) = named(&input, cwd)
    {
        files.push(path);
    }
    let command = |tool: &str, path: &Path| {
        let file = sh_quote(&shown_path(cwd, path));
        Act {
            tool: RUN.to_owned(),
            input: json!({ "command": format!("{tool} {file}") }),
            kind: Kind::Write(path.to_path_buf()),
            part: 0,
        }
    };
    let mut acts: Vec<Act> = match kind {
        Some("read" | "search") => files.iter().map(|path| read_act(path)).collect(),
        Some("edit") => files.iter().map(|path| change(path)).collect(),
        Some("delete") => files.iter().map(|path| command("rm", path)).collect(),
        Some("move") => match files.as_slice() {
            // Where it goes is written too; hooks have seen both in the command.
            [from, to] => vec![Act {
                tool: RUN.to_owned(),
                input: json!({
                    "command": format!(
                        "mv {} {}",
                        sh_quote(&shown_path(cwd, from)),
                        sh_quote(&shown_path(cwd, to))
                    ),
                }),
                kind: Kind::Write(to.clone()),
                part: 0,
            }],
            _ => files.iter().map(|path| command("mv", path)).collect(),
        },
        Some("fetch") => {
            return vec![
                input
                    .get("url")
                    .and_then(Value::as_str)
                    .map_or_else(|| Act::other(name, input.clone()), Act::reach),
            ];
        }
        Some("execute") => {
            return vec![input.get("command").and_then(Value::as_str).map_or_else(
                || Act::other(name, input.clone()),
                |command| Act::run(command, Some(OUTSIDE.to_owned())),
            )];
        }
        // Thinking changes nothing outside the agent.
        Some("think") => return vec![Act::harmless(name, input.clone())],
        _ => return vec![Act::other(name, input.clone())],
    };
    if acts.is_empty() {
        acts.push(Act::other(name, input));
    }
    act::numbered(acts)
}

/// The file a call's input names, where it names one.
fn named(input: &Value, cwd: &Path) -> Option<PathBuf> {
    ["path", "file_path", "filePath"]
        .iter()
        .find_map(|key| input.get(*key).and_then(Value::as_str))
        .map(|path| act::real(&resolve(cwd, path)))
}

/// A file changed, as an edit of it.
fn change(path: &Path) -> Act {
    Act {
        tool: "Edit".to_owned(),
        input: json!({ "file_path": path.to_string_lossy() }),
        kind: Kind::Write(path.to_path_buf()),
        part: 0,
    }
}

/// `more` over `into`: a field left out or null leaves what was there.
fn overlay(into: &mut Value, more: &Value) {
    let (Some(into), Some(more)) = (into.as_object_mut(), more.as_object()) else {
        return;
    };
    for (key, value) in more {
        if !value.is_null() {
            into.insert(key.clone(), value.clone());
        }
    }
}
