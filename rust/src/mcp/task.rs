//! The `antigravity_task` tool: one whole task handed to `agy` over ACP under the research
//! policy, its progress passed on, its answer bounded, its full transcript kept on disk.
//!
//! Antigravity's terms allow the unmodified harness as a subagent of another harness on the
//! owner's own login; this hands it a task and takes the answer. Nothing here reads its
//! credential, and a login's environment root is the only thing the store names.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};

use crate::model::paths::Home;
use crate::providers::harness::acp::{
    AcpError, CancelToken, Config, Event, StopReason, Transport, run_task,
};
use crate::providers::harness::antigravity::Antigravity;
use crate::providers::harness::{Harness, HarnessLogin, Policy, Task, TaskUpdate};

/// The final answer kept whole up to this many bytes; beyond it, head and tail.
pub const ANSWER_LIMIT: usize = 40 * 1024;
/// How much of the head and of the tail a longer answer keeps.
const HEAD: usize = 30 * 1024;
const TAIL: usize = 8 * 1024;

/// What the owner does when no login can take a task.
const SIGN_IN_HELP: &str = "Run `zclaude open` and add an Antigravity login in the console \
    (Providers, Antigravity, Sign in); the tool works as soon as a login is listed.";

/// Starts the agent for a login in a directory.
pub type Connect = Box<dyn Fn(&HarnessLogin, &Path) -> std::io::Result<Transport>>;

/// How tasks reach the agent: swapped in tests for an in-memory fake.
pub struct Backend {
    pub home: Home,
    pub machine: String,
    /// The server's own working directory, the default `cwd`.
    pub cwd: PathBuf,
    /// Whether a login has room (its usage windows are not exhausted; unreadable usage counts as room).
    pub has_room: Arc<dyn Fn(&HarnessLogin) -> bool + Send + Sync>,
    /// Starts the agent for a login in a directory.
    pub connect: Connect,
    /// How often a quiet task reports (the progress notifications).
    pub heartbeat: Duration,
    /// How long the agent may stay silent before the task is given up.
    pub idle: Duration,
}

impl Backend {
    /// The real thing: `agy` on the PATH, its usage read with `agy usage --json`.
    #[must_use]
    pub fn live(home: Home, cwd: PathBuf, harness: Antigravity) -> Self {
        let usage = harness.clone();
        let spawn = harness;
        Self {
            home,
            machine: crate::model::router_state::hostname(),
            cwd,
            has_room: Arc::new(move |login| {
                usage.usage(login).map_or(true, |windows| {
                    windows.iter().all(|w| !w.critical && w.pct < 100.0)
                })
            }),
            connect: Box::new(move |login, cwd| Transport::spawn(&spawn.command(login, cwd))),
            heartbeat: Duration::from_secs(15),
            idle: Duration::from_secs(900),
        }
    }

    fn transcripts(&self) -> PathBuf {
        self.home.root().join("harness").join("transcripts")
    }
}

/// `research` reads and searches; `plan` asks for a plan and nothing else. Both run under
/// [`Policy::RESEARCH`]: the mode shapes the question, never the permissions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Research,
    Plan,
}

/// A task as the tool is called.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Call {
    pub prompt: String,
    pub mode: Mode,
    pub cwd: Option<PathBuf>,
}

impl Call {
    /// The tool's arguments.
    ///
    /// # Errors
    ///
    /// A missing or empty `prompt`, or a `mode` that is neither word.
    pub fn from_args(args: &Value) -> Result<Self, String> {
        let prompt = args
            .get("prompt")
            .and_then(Value::as_str)
            .filter(|p| !p.trim().is_empty())
            .ok_or("`prompt` is required: the one self-contained question or task")?
            .to_owned();
        let mode = match args.get("mode").and_then(Value::as_str) {
            None | Some("research") => Mode::Research,
            Some("plan") => Mode::Plan,
            Some(other) => return Err(format!("`mode` is research or plan, not {other:?}")),
        };
        let cwd = args
            .get("cwd")
            .and_then(Value::as_str)
            .filter(|c| !c.is_empty())
            .map(PathBuf::from);
        Ok(Self { prompt, mode, cwd })
    }

    fn framed(&self) -> String {
        match self.mode {
            Mode::Research => self.prompt.clone(),
            Mode::Plan => format!(
                "Plan only. Change nothing and run nothing; read what you need and answer with a \
                 step-by-step plan for the task below.\n\n{}",
                self.prompt
            ),
        }
    }
}

/// What a call returns to the MCP client.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolResult {
    pub text: String,
    pub is_error: bool,
}

impl ToolResult {
    fn ok(text: String) -> Self {
        Self {
            text,
            is_error: false,
        }
    }

    fn error(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            is_error: true,
        }
    }

    /// The `tools/call` result body.
    #[must_use]
    pub fn to_value(&self) -> Value {
        json!({ "content": [{ "type": "text", "text": self.text }], "isError": self.is_error })
    }
}

/// `text` whole up to [`ANSWER_LIMIT`] bytes, else its head and tail around a note of what was
/// left out (cut on character boundaries).
#[must_use]
pub fn bound(text: &str) -> String {
    if text.len() <= ANSWER_LIMIT {
        return text.to_owned();
    }
    let mut head = HEAD;
    while !text.is_char_boundary(head) {
        head -= 1;
    }
    let mut tail = text.len() - TAIL;
    while !text.is_char_boundary(tail) {
        tail += 1;
    }
    format!(
        "{}\n\n[... {} bytes omitted; the full answer is in the transcript ...]\n\n{}",
        text.get(..head).unwrap_or_default(),
        tail - head,
        text.get(tail..).unwrap_or_default()
    )
}

/// The session's transcript, one JSON line per event, appended as they arrive.
struct Transcript {
    dir: PathBuf,
    file: Option<(PathBuf, std::fs::File)>,
    /// Events before the session id (the name) is known.
    held: Vec<Value>,
}

impl Transcript {
    fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            file: None,
            held: Vec::new(),
        }
    }

    fn path(&self) -> Option<&Path> {
        self.file.as_ref().map(|(path, _)| path.as_path())
    }

    fn open(&mut self, name: &str) {
        let safe: String = name
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let path = self.dir.join(format!("{safe}.jsonl"));
        let opened = std::fs::create_dir_all(&self.dir).and_then(|()| {
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path)
        });
        match opened {
            Ok(file) => {
                self.file = Some((path, file));
                for line in std::mem::take(&mut self.held) {
                    self.write(&line);
                }
            }
            Err(error) => tracing::warn!(path = %path.display(), %error, "transcript not opened"),
        }
    }

    fn write(&mut self, line: &Value) {
        if let Some((_, file)) = &mut self.file {
            let _ = writeln!(file, "{line}");
        } else {
            self.held.push(line.clone());
        }
    }

    fn event(&mut self, event: &Event) {
        let at = crate::model::time::now_ms();
        let line = match event {
            Event::Update(TaskUpdate::Session(id)) => {
                self.open(id);
                json!({ "at": at, "kind": "session", "id": id })
            }
            Event::Update(TaskUpdate::Text(text)) => {
                json!({ "at": at, "kind": "text", "text": text })
            }
            Event::Update(TaskUpdate::Tool { name, status }) => {
                json!({ "at": at, "kind": "tool", "name": name, "status": status })
            }
            Event::Update(TaskUpdate::Permission { tool, granted }) => {
                json!({ "at": at, "kind": "permission", "tool": tool, "granted": granted })
            }
            Event::Update(TaskUpdate::Done { text }) => {
                json!({ "at": at, "kind": "done", "text": text })
            }
            Event::Update(TaskUpdate::Failed(why)) => {
                json!({ "at": at, "kind": "failed", "why": why })
            }
            Event::Heartbeat { elapsed } => {
                json!({ "at": at, "kind": "heartbeat", "elapsedMs": u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX) })
            }
        };
        self.write(&line);
    }
}

fn sign_in_error(detail: &str) -> ToolResult {
    ToolResult::error(format!(
        "Antigravity needs a sign-in ({detail}). {SIGN_IN_HELP}"
    ))
}

/// The progress message for an event worth telling the client about (`None`: not worth it; the
/// text stream would flood the client and means nothing as a count).
fn progress_message(event: &Event) -> Option<String> {
    match event {
        Event::Heartbeat { elapsed } => Some(format!("working, {}s", elapsed.as_secs())),
        Event::Update(TaskUpdate::Tool { name, status }) => Some(format!("{name}: {status}")),
        Event::Update(TaskUpdate::Session(id)) => Some(format!("session {id} started")),
        Event::Update(_) => None,
    }
}

/// Run one task. `progress` is called with a message for each event worth reporting. `None`:
/// the task was cancelled, and nothing is answered.
pub async fn run(
    backend: &Backend,
    call: &Call,
    cancel: &CancelToken,
    progress: &mut dyn FnMut(String),
) -> Option<ToolResult> {
    let cwd = call.cwd.clone().unwrap_or_else(|| backend.cwd.clone());
    if !cwd.is_dir() {
        return Some(ToolResult::error(format!(
            "`cwd` {} is not a directory",
            cwd.display()
        )));
    }
    let logins = super::logins::read(&backend.home, &backend.machine);
    if logins.is_empty() {
        return Some(sign_in_error(
            "no Antigravity login is set up on this machine",
        ));
    }
    let room = Arc::clone(&backend.has_room);
    let candidates = logins.clone();
    let with_room =
        tokio::task::spawn_blocking(move || candidates.into_iter().find(|login| room(login)))
            .await
            .ok()
            .flatten();
    let Some(login) = with_room else {
        let names: Vec<_> = logins.iter().map(|l| l.profile.as_str()).collect();
        return Some(ToolResult::error(format!(
            "Every Antigravity login is at its usage limit ({}). Try again after a window resets.",
            names.join(", ")
        )));
    };
    let transport = match (backend.connect)(&login, &cwd) {
        Ok(transport) => transport,
        Err(error) => {
            return Some(ToolResult::error(format!(
                "`agy` could not be started for login {}: {error}. Is Antigravity installed and `agy` on the PATH?",
                login.profile
            )));
        }
    };
    let mut config = Config::new(Policy::RESEARCH, vec![cwd.clone()]);
    config.heartbeat = backend.heartbeat;
    config.idle_timeout = backend.idle;
    let task = Task {
        prompt: call.framed(),
        cwd,
        model: None,
        policy: Policy::RESEARCH,
        resume: None,
    };
    let mut transcript = Transcript::new(backend.transcripts());
    let mut sink = |event: Event| {
        transcript.event(&event);
        if let Some(message) = progress_message(&event) {
            progress(message);
        }
    };
    let outcome = run_task(transport, config, &task, cancel, &mut sink).await;
    let kept = transcript
        .path()
        .map_or_else(String::new, |p| format!("\nTranscript: {}", p.display()));
    match outcome {
        Ok(done) => {
            let answer = if done.text.trim().is_empty() {
                "(the agent returned no text)".to_owned()
            } else {
                bound(&done.text)
            };
            let note = match done.stop {
                StopReason::EndTurn => String::new(),
                other => format!("\nThe turn ended early: {other:?}."),
            };
            Some(ToolResult::ok(format!(
                "{answer}\n\n---\nAntigravity session {}, login {}.{note}{kept}",
                done.session, login.profile
            )))
        }
        Err(AcpError::Cancelled) => None,
        Err(AcpError::SignInNeeded { message, .. }) => Some(sign_in_error(&message)),
        Err(error) => Some(ToolResult::error(format!(
            "The Antigravity task failed: {error}.{kept}"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_short_answer_is_whole_and_a_long_one_keeps_head_and_tail() {
        assert_eq!(bound("short"), "short");
        let exact = "x".repeat(ANSWER_LIMIT);
        assert_eq!(bound(&exact), exact);
        let long = format!(
            "{}{}{}",
            "H".repeat(HEAD),
            "m".repeat(5000),
            "T".repeat(TAIL + 1)
        );
        let cut = bound(&long);
        assert!(cut.starts_with(&"H".repeat(HEAD)));
        assert!(cut.ends_with(&"T".repeat(TAIL)));
        assert!(cut.contains("bytes omitted"));
        assert!(cut.len() < long.len());
    }

    #[test]
    fn the_cut_never_splits_a_character() {
        let long = "é".repeat(ANSWER_LIMIT);
        let cut = bound(&long);
        assert!(cut.contains("omitted"));
        assert!(cut.chars().all(|c| c == 'é' || c.is_ascii()));
    }

    #[test]
    fn arguments_are_checked() {
        assert!(Call::from_args(&json!({})).is_err());
        assert!(Call::from_args(&json!({"prompt": "  "})).is_err());
        assert!(Call::from_args(&json!({"prompt": "q", "mode": "write"})).is_err());
        let call = Call::from_args(&json!({"prompt": "q", "mode": "plan", "cwd": "/x"})).unwrap();
        assert_eq!(call.mode, Mode::Plan);
        assert!(call.framed().starts_with("Plan only"));
        assert_eq!(
            Call::from_args(&json!({"prompt": "q"})).unwrap().mode,
            Mode::Research
        );
    }
}
