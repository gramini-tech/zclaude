//! The `antigravity_task` tool: one whole task handed to an agent with a login of its own, as a
//! session that may only read. Its progress is passed on and its answer bounded; the whole of
//! it is in the session's log, and the session is on the deck like any other.
//!
//! The terms of such a plan allow the unmodified program as a subagent of another harness on
//! the owner's own login; this hands it a task and takes the answer. Nothing here reads its
//! credential.

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::future::LocalBoxFuture;
use serde_json::{Value, json};
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

use super::ToolResult;
use super::server::{Offers, Progress};
use crate::harness::agent::{HarnessLogin, is_signed_out};
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::native::cancel::Cancel;
use crate::session::block::{Block, say_all};
use crate::session::event::{Body, Event, Part, TurnEnd, calls};
use crate::session::ground::Ground;
use crate::session::ids::ItemId;
use crate::session::log;
use crate::session::options::MODE;
use crate::session::talk::Talk;

/// The final answer kept whole up to this many bytes; beyond it, head and tail.
pub const ANSWER_LIMIT: usize = 40 * 1024;
/// How much of the head and of the tail a longer answer keeps.
const HEAD: usize = 30 * 1024;
const TAIL: usize = 8 * 1024;
/// How long the daemon may take to start.
const START: Duration = Duration::from_secs(15);

/// What the owner does when no login can take a task.
const SIGN_IN_HELP: &str = "Run `cdeck open` and add an Antigravity login in the console \
    (Providers, Antigravity, Sign in); the tool works as soon as a login is listed.";

/// What a task needs of the machine.
pub struct Backend {
    pub home: Home,
    pub machine: String,
    /// The server's own working directory, the default `cwd`.
    pub cwd: PathBuf,
    /// Whether a login has room (blocking).
    pub has_room: Arc<dyn Fn(&HarnessLogin) -> bool + Send + Sync>,
    /// Starts the daemon where it is not running (blocking).
    pub start_daemon: Arc<dyn Fn() + Send + Sync>,
    /// How often a quiet task reports (the progress notifications).
    pub heartbeat: Duration,
}

impl Backend {
    #[must_use]
    pub fn live(home: Home, env: Env, cwd: PathBuf) -> Self {
        let daemon_of = home.clone();
        Self {
            home,
            machine: crate::model::router_state::hostname(),
            cwd,
            has_room: Arc::new(HarnessLogin::has_room),
            start_daemon: Arc::new(move || {
                let _ = crate::launch::ensure_router(&daemon_of, &env, START);
            }),
            heartbeat: Duration::from_secs(15),
        }
    }
}

/// The tool's name; with the server's name it is `mcp__cdeck__antigravity_task` in Claude Code.
pub const TOOL: &str = "antigravity_task";
/// The name the server is registered under.
pub const SERVER_NAME: &str = crate::native::mcp::own::CDECK;

fn tool_definition() -> Value {
    json!({
        "name": TOOL,
        "title": "Antigravity task",
        "description": "Hand one whole, self-contained research or planning task to Google \
            Antigravity (the `agy` agent, on the owner's own login). It reads files and searches \
            the web in its own loop under a read-only policy (it never writes or runs commands) \
            and returns its final answer, which can take many minutes. Phrase the prompt so it \
            stands alone: Antigravity sees none of this conversation.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "prompt": {
                    "type": "string",
                    "description": "The complete, self-contained question or task."
                },
                "mode": {
                    "type": "string",
                    "enum": ["research", "plan"],
                    "default": "research",
                    "description": "research: investigate and answer. plan: answer with a step-by-step plan."
                },
                "cwd": {
                    "type": "string",
                    "description": "Directory the task works in (default: the server's working directory)."
                }
            },
            "required": ["prompt"]
        },
        "annotations": { "readOnlyHint": true, "openWorldHint": true }
    })
}

impl Offers for Backend {
    const NAME: &'static str = SERVER_NAME;
    const ABOUT: &'static str = "One tool, antigravity_task: delegate a whole research or planning \
        task to Antigravity. It takes minutes; progress is reported while it runs.";

    fn tools(&self) -> Vec<Value> {
        vec![tool_definition()]
    }

    fn call(
        self: Rc<Self>,
        name: &str,
        input: &Value,
        cancel: Cancel,
        mut progress: Progress,
    ) -> Result<LocalBoxFuture<'static, Option<ToolResult>>, String> {
        if name != TOOL {
            return Err("unknown tool".to_owned());
        }
        let call = Call::from_args(input)?;
        Ok(Box::pin(async move {
            run(&self, &call, &cancel, &mut progress).await
        }))
    }
}

/// `research` reads and searches; `plan` asks for a plan and nothing else. Neither may change
/// anything: the mode shapes the question, never the permissions.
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

fn sign_in_error(detail: &str) -> ToolResult {
    ToolResult::error(format!(
        "Antigravity needs a sign-in ({detail}). {SIGN_IN_HELP}"
    ))
}

/// What comes back from the thread that has the session.
enum News {
    Opened(Talk),
    Did(String),
    /// Its last word, or why there is none.
    Over(Result<String, ToolResult>),
}

/// Run one task. `progress` is called with a message for each event worth reporting. `None`:
/// the task was cancelled, and nothing is answered.
async fn run(
    backend: &Backend,
    call: &Call,
    cancel: &Cancel,
    progress: &mut dyn FnMut(String),
) -> Option<ToolResult> {
    let cwd = call.cwd.clone().unwrap_or_else(|| backend.cwd.clone());
    if !cwd.is_dir() {
        return Some(ToolResult::error(format!(
            "`cwd` {} is not a directory",
            cwd.display()
        )));
    }
    let logins = crate::harness::agent::logins::read(&backend.home, &backend.machine);
    if logins.is_empty() {
        return Some(sign_in_error(
            "no Antigravity login is set up on this machine",
        ));
    }
    let (send, mut heard) = unbounded_channel();
    // A thread of its own, since a process that is told to end does not wait for it.
    std::thread::spawn({
        let (home, prompt) = (backend.home.clone(), call.framed());
        let (has_room, start) = (
            Arc::clone(&backend.has_room),
            Arc::clone(&backend.start_daemon),
        );
        let cancel = cancel.clone();
        move || {
            let end = login_with_room(logins, &*has_room).and_then(|login| {
                start();
                converse(&home, &login, &cwd, &prompt, &cancel, &send)
            });
            let _ = send.send(News::Over(end));
        }
    });
    let (began, mut talk) = (Instant::now(), None);
    loop {
        tokio::select! {
            () = cancel.cancelled() => {
                // Said before the turn began, the thread itself stops it.
                if let Some(talk) = talk {
                    let _ = crate::model::pool::begin(move || Talk::stop(&talk)).await;
                }
                return None;
            }
            news = heard.recv() => match news? {
                News::Opened(opened) => {
                    progress(format!("session {} started", opened.id));
                    talk = Some(opened);
                }
                News::Did(what) => progress(what),
                News::Over(end) => return Some(end.map_or_else(|error| error, ToolResult::ok)),
            },
            () = tokio::time::sleep(backend.heartbeat) => {
                progress(format!("working, {}s", began.elapsed().as_secs()));
            }
        }
    }
}

fn login_with_room(
    logins: Vec<HarnessLogin>,
    has_room: &dyn Fn(&HarnessLogin) -> bool,
) -> Result<HarnessLogin, ToolResult> {
    let names: Vec<String> = logins.iter().map(|login| login.profile.clone()).collect();
    logins.into_iter().find(has_room).ok_or_else(|| {
        ToolResult::error(format!(
            "Every Antigravity login is at its usage limit ({}). Try again after a window resets.",
            names.join(", ")
        ))
    })
}

fn failed(error: crate::model::api::ApiError) -> ToolResult {
    ToolResult::error(match error.hint {
        Some(hint) => format!("{} {hint}", error.message),
        None => error.message,
    })
}

/// Give the task to a new session on `login`, tell what it does, and return what it answered.
fn converse(
    home: &Home,
    login: &HarnessLogin,
    cwd: &std::path::Path,
    prompt: &str,
    cancel: &Cancel,
    send: &UnboundedSender<News>,
) -> Result<String, ToolResult> {
    let open = json!({
        "ground": Ground::at(cwd), "harness": login.agent, "profile": login.profile, "set": { MODE: "plan" },
    });
    let mut talk = Talk::open(home, "mcp", open).map_err(failed)?;
    let _ = send.send(News::Opened(talk.clone()));
    let mut answer = Answer {
        item: talk.say(&[Block::text(prompt)]).map_err(failed)?,
        words: Vec::new(),
        end: None,
    };
    if cancel.is_cancelled() {
        let _ = talk.stop();
    }
    talk.follow(&mut |value| {
        if let Ok(event) = serde_json::from_value::<Event>(value) {
            answer.take(event.body, &mut |did| {
                let _ = send.send(News::Did(did));
            });
        }
        answer.end.is_none()
    })
    .map_err(failed)?;
    let dir = log::dir_of(home, &talk.id).unwrap_or_default();
    let kept = format!("Transcript: {}", dir.join(log::LOG).display());
    match answer.end {
        Some(TurnEnd::Done) => {
            let words = answer.words.join("\n\n");
            let words = if words.trim().is_empty() {
                "(the agent returned no text)".to_owned()
            } else {
                bound(&words)
            };
            Ok(format!(
                "{words}\n\n---\nSession {}, login {}.\n{kept}",
                talk.id, login.profile
            ))
        }
        Some(TurnEnd::Failed(fault)) if is_signed_out(&fault) => {
            Err(sign_in_error(&format!("{} {}", fault.what, fault.next)))
        }
        Some(TurnEnd::Failed(fault)) => Err(ToolResult::error(format!(
            "The task failed: {} {}\n{kept}",
            fault.what, fault.next
        ))),
        Some(TurnEnd::Refused) => Err(ToolResult::error(format!(
            "The agent refused the task.\n{kept}"
        ))),
        Some(TurnEnd::Stopped) | None => {
            Err(ToolResult::error(format!("The task was stopped.\n{kept}")))
        }
    }
}

/// What a session has answered so far to what was said to it.
struct Answer {
    item: ItemId,
    words: Vec<String>,
    end: Option<TurnEnd>,
}

impl Answer {
    fn take(&mut self, body: Body, did: &mut dyn FnMut(String)) {
        if let Some(how) = body.end_of(&self.item) {
            self.end = Some(how.clone());
        }
        match body {
            Body::Replied { parts, .. } => {
                for call in calls(&parts) {
                    did(call.name.clone());
                }
                for part in parts {
                    if let Part::Text { text } = part {
                        self.words.push(text);
                    }
                }
            }
            Body::Asked(ask) => did(format!("it waits for you in cdeck: {}", ask.title)),
            Body::Shown { id, blocks, .. } if id == self.item => self.words.push(say_all(&blocks)),
            // Ended from elsewhere: no word of the turn's end follows.
            Body::Closed => self.end = Some(TurnEnd::Stopped),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_ended_from_elsewhere_ends_the_wait() {
        let mut answer = Answer {
            item: "i".into(),
            words: vec![],
            end: None,
        };
        answer.take(Body::Closed, &mut |_| {});
        assert_eq!(answer.end, Some(TurnEnd::Stopped));
    }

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
