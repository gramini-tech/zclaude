//! A research subagent served by a harness login: the router does not forward the request, it
//! hands the subagent's whole task to the login's agent (`agy` over ACP) and answers Claude
//! Code with the result as one Anthropic message.
//!
//! Antigravity's terms (section 6) allow the unmodified harness as a subagent of another
//! harness and forbid a raw model proxy, so this never relays call by call: Claude Code's tool
//! definitions are not forwarded, the agent uses its own tools under the research policy, and
//! one request becomes one task (one ledger row). The reply streams as text deltas while the
//! task runs, with a `ping` on each heartbeat so the connection is not taken for dead.
//!
//! A follow-up from the same subagent (the same `x-claude-code-agent-id`, a history longer
//! than its first turn) resumes the same ACP session (`session/load`); the agent-to-session map
//! is kept in `router/harness-sessions.json`.
//!
//! Before the first output the task may be refused (no such login, a working directory that is
//! not on this machine, a sign-in needed, the agent dying): the attempt loop then moves to the
//! next target. After output began there is no hand-off, and a failure is an `error` event.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use http::{HeaderMap, HeaderValue};
use serde_json::{Value, json};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

use crate::model::paths::Home;
use crate::model::store::{self, Read};
use crate::providers::Unsupported;
use crate::providers::harness::acp::{
    AcpError, CancelToken, Config, Event, Outcome, StopReason, Transport, run_task,
};
use crate::providers::harness::{HarnessLogin, Policy, Task, TaskUpdate};
use crate::providers::translate::{Blocks, Usage, frame, stream_error};
use crate::router::attempt::{EventStream, Upstream};

/// Claude Code's subagent id header.
pub const AGENT_HEADER: &str = "x-claude-code-agent-id";
/// Where the model name in the reply says who answered.
const MODEL: &str = "antigravity";
/// A refused login sits out this long when it needs the owner (a sign-in), or this long when
/// the agent could not be run.
const SIGN_IN_SIT_OUT_MS: u64 = 600_000;
const DOWN_SIT_OUT_MS: u64 = 60_000;
/// Agent ids kept for resuming: this old, and at most this many.
const KEEP_MS: u64 = 7 * 24 * 3_600_000;
const KEEP_MAX: usize = 500;

/// Starts the agent for a login in a directory.
pub type Connect = Arc<dyn Fn(&HarnessLogin, &Path) -> std::io::Result<Transport> + Send + Sync>;

/// What a harness task needs of the machine: the logins file, a way to start the agent, how
/// often a quiet task pings and how long it may be silent.
pub struct Host {
    pub home: Home,
    pub machine: String,
    /// The directory a task runs in when the request names none.
    pub cwd: PathBuf,
    pub connect: Connect,
    pub heartbeat: Duration,
    pub idle: Duration,
    sessions: Mutex<()>,
}

/// Why a task was not started, and for how long the login sits out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refused {
    pub why: String,
    pub sit_out_ms: Option<u64>,
}

impl Refused {
    fn plain(why: impl Into<String>) -> Self {
        Self {
            why: why.into(),
            sit_out_ms: None,
        }
    }

    fn down(why: impl Into<String>, ms: u64) -> Self {
        Self {
            why: why.into(),
            sit_out_ms: Some(ms),
        }
    }
}

impl Host {
    #[must_use]
    pub fn new(home: Home, machine: String, cwd: PathBuf, connect: Connect) -> Self {
        Self {
            home,
            machine,
            cwd,
            connect,
            heartbeat: Duration::from_secs(15),
            idle: Duration::from_secs(900),
            sessions: Mutex::new(()),
        }
    }

    /// The real thing: `agy` on the PATH, one process per task.
    #[must_use]
    pub fn live(
        home: Home,
        cwd: PathBuf,
        harness: crate::providers::harness::antigravity::Antigravity,
    ) -> Self {
        use crate::providers::harness::Harness as _;
        Self::new(
            home,
            crate::model::router_state::hostname(),
            cwd,
            Arc::new(move |login, dir| Transport::spawn(&harness.command(login, dir))),
        )
    }

    fn sessions_file(&self) -> PathBuf {
        self.home.router_dir().join("harness-sessions.json")
    }

    /// The session an agent id's earlier task ran in, and on which login.
    fn remembered(&self, agent: &str) -> Option<(String, String)> {
        let _held = self
            .sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Read::Json(file) = store::read_json(&self.sessions_file()) else {
            return None;
        };
        let entry = file.get("sessions")?.get(agent)?;
        Some((
            entry.get("session")?.as_str()?.to_owned(),
            entry.get("login")?.as_str()?.to_owned(),
        ))
    }

    /// Remember the session an agent id's task runs in (oldest entries and old ones go).
    fn remember(&self, agent: &str, session: &str, login: &str) {
        let _held = self
            .sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let path = self.sessions_file();
        let now = crate::model::time::now_ms().unsigned_abs();
        let mut entries: Vec<(String, Value)> = match store::read_json(&path) {
            Read::Json(file) => file
                .get("sessions")
                .and_then(Value::as_object)
                .map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
                .unwrap_or_default(),
            _ => Vec::new(),
        };
        entries.retain(|(key, value)| {
            key != agent
                && value
                    .get("at")
                    .and_then(Value::as_u64)
                    .is_some_and(|at| now.saturating_sub(at) < KEEP_MS)
        });
        entries.push((
            agent.to_owned(),
            json!({ "session": session, "login": login, "at": now }),
        ));
        let from = entries.len().saturating_sub(KEEP_MAX);
        let kept: serde_json::Map<String, Value> = entries.into_iter().skip(from).collect();
        if let Err(error) = store::write_json_atomic(
            &path,
            &json!({ "version": 1, "sessions": Value::Object(kept) }),
            0o600,
        ) {
            tracing::warn!(%error, "the harness session map was not written");
        }
    }

    /// Run the request's task on `login` and answer it as a streamed Anthropic message.
    ///
    /// # Errors
    ///
    /// The task could not be started or produced nothing before it failed; no byte has gone
    /// to the client.
    pub async fn serve(
        &self,
        login: &str,
        body: Option<&Value>,
        headers: &HeaderMap,
    ) -> Result<Upstream, Refused> {
        let body = body.ok_or_else(|| Refused::plain("the request body is not JSON"))?;
        if body.get("stream").and_then(Value::as_bool) != Some(true) {
            return Err(Refused::plain("a harness answers streamed requests only"));
        }
        let entry = crate::mcp::logins::read(&self.home, &self.machine)
            .into_iter()
            .find(|l| l.profile == login)
            .ok_or_else(|| {
                Refused::down(
                    format!("login {login} is not in the harness login store on this machine"),
                    DOWN_SIT_OUT_MS,
                )
            })?;
        let agent = headers
            .get(AGENT_HEADER)
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|a| !a.is_empty());
        let follow_up = turns(body) > 1;
        let resume = match agent.filter(|_| follow_up).and_then(|a| self.remembered(a)) {
            Some((_, on)) if on != login => {
                return Err(Refused::plain(format!(
                    "the subagent's session lives on login {on}"
                )));
            }
            Some((session, _)) => Some(session),
            None => None,
        };
        let prompt = prompt_of(body, resume.is_some())
            .ok_or_else(|| Refused::plain("the request carries no task text"))?;
        let cwd = match crate::providers::google::rule::working_dir(body) {
            Some(dir) => {
                let dir = PathBuf::from(dir);
                if !dir.is_dir() {
                    return Err(Refused::plain(format!(
                        "the working directory {} is not on this machine",
                        dir.display()
                    )));
                }
                dir
            }
            None => self.cwd.clone(),
        };
        let prompt_tokens = estimate(prompt.len());
        let started = self.start(entry, prompt, cwd, resume).await.map_err(
            |failure| match failure {
                AcpError::SignInNeeded { message, .. } => Refused::down(
                    format!(
                        "login {login} needs a sign-in ({message}); sign in again in the console"
                    ),
                    SIGN_IN_SIT_OUT_MS,
                ),
                AcpError::SessionNotFound(session) => {
                    Refused::plain(format!("the agent no longer holds session {session}"))
                }
                other => Refused::down(format!("login {login}: {other}"), DOWN_SIT_OUT_MS),
            },
        )?;
        if let (Some(agent), Some(session)) = (agent, &started.session) {
            self.remember(agent, session, login);
        }
        let mut headers = HeaderMap::new();
        headers.insert(
            http::header::CONTENT_TYPE,
            HeaderValue::from_static("text/event-stream"),
        );
        headers.insert(
            http::header::CACHE_CONTROL,
            HeaderValue::from_static("no-cache"),
        );
        Ok(Upstream::Events {
            status: http::StatusCode::OK,
            headers,
            body: answer(started, prompt_tokens),
        })
    }

    /// Start the task on its own thread and wait for its first output.
    async fn start(
        &self,
        login: HarnessLogin,
        prompt: String,
        cwd: PathBuf,
        resume: Option<String>,
    ) -> Result<Started, AcpError> {
        let (tx, mut rx) = unbounded_channel::<Message>();
        let cancel = CancelToken::new();
        let guard = CancelOnDrop(cancel.clone());
        let connect = Arc::clone(&self.connect);
        let (heartbeat, idle) = (self.heartbeat, self.idle);
        let thread_cancel = cancel.clone();
        std::thread::spawn(move || {
            let built = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build();
            let Ok(runtime) = built else {
                let _ = tx.send(Message::End(Err(AcpError::Died(
                    "no runtime for the agent".to_owned(),
                ))));
                return;
            };
            runtime.block_on(async move {
                let transport = match connect(&login, &cwd) {
                    Ok(transport) => transport,
                    Err(error) => {
                        let _ = tx.send(Message::End(Err(AcpError::Died(format!(
                            "`agy` could not be started: {error}"
                        )))));
                        return;
                    }
                };
                let mut config = Config::new(Policy::RESEARCH, vec![cwd.clone()]);
                config.heartbeat = heartbeat;
                config.idle_timeout = idle;
                let task = Task {
                    prompt,
                    cwd,
                    model: None,
                    policy: Policy::RESEARCH,
                    resume,
                };
                let (sink_tx, sink_cancel) = (tx.clone(), thread_cancel.clone());
                let mut sink = move |event: Event| {
                    if sink_tx.send(Message::Event(event)).is_err() {
                        sink_cancel.cancel();
                    }
                };
                let outcome = run_task(transport, config, &task, &thread_cancel, &mut sink).await;
                let _ = tx.send(Message::End(outcome));
            });
        });

        let mut session = None;
        let mut queue = VecDeque::new();
        let output = loop {
            match rx.recv().await {
                Some(Message::Event(Event::Update(TaskUpdate::Session(id)))) => session = Some(id),
                Some(Message::Event(Event::Update(TaskUpdate::Text(text)))) => {
                    queue.push_back(text);
                    break Output::Begun;
                }
                Some(Message::Event(Event::Update(TaskUpdate::Tool { .. }))) => {
                    break Output::Begun;
                }
                Some(Message::Event(_)) => {}
                Some(Message::End(Ok(outcome))) => {
                    if outcome.text.trim().is_empty() {
                        return Err(AcpError::Protocol("the agent returned no text".to_owned()));
                    }
                    break Output::Ended(outcome);
                }
                Some(Message::End(Err(error))) => return Err(error),
                None => return Err(AcpError::Died("the agent's task thread ended".to_owned())),
            }
        };
        let mut over = None;
        if let Output::Ended(outcome) = output {
            queue.push_back(outcome.text.clone());
            over = Some(Ok(outcome));
        }
        Ok(Started {
            session,
            rx,
            queue,
            over,
            _guard: guard,
        })
    }
}

/// What the task's thread reports.
enum Message {
    Event(Event),
    End(Result<Outcome, AcpError>),
}

enum Output {
    /// Text or a tool call came: the task is under way.
    Begun,
    /// The task ended before any streamed output (its whole answer arrived at the end).
    Ended(Outcome),
}

/// A task whose first output has come.
struct Started {
    session: Option<String>,
    rx: UnboundedReceiver<Message>,
    queue: VecDeque<String>,
    over: Option<Result<Outcome, AcpError>>,
    /// Held for the reply's life: dropped with it, the task is cancelled.
    _guard: CancelOnDrop,
}

/// Cancels the task when the reply is dropped (the client went away).
struct CancelOnDrop(CancelToken);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

/// Tokens in `bytes` of text, by the usual four a token (the agent reports none over ACP).
fn estimate(bytes: usize) -> u64 {
    u64::try_from(bytes.div_ceil(4)).unwrap_or(u64::MAX)
}

/// The streamed reply: `message_start`, the task's text as deltas, a `ping` on each heartbeat,
/// then the closing events (or an `error` event if the task failed after output began).
fn answer(started: Started, prompt_tokens: u64) -> EventStream {
    struct State {
        started: Started,
        blocks: Blocks,
        pending: VecDeque<Bytes>,
        chars: usize,
        prompt_tokens: u64,
        done: bool,
    }
    let mut blocks = Blocks::new(MODEL, format!("msg_{}", crate::model::time::now_ms()));
    let pending: VecDeque<Bytes> = blocks
        .start(Usage {
            input_tokens: prompt_tokens,
            ..Usage::default()
        })
        .into();
    let state = State {
        started,
        blocks,
        pending,
        chars: 0,
        prompt_tokens,
        done: false,
    };
    Box::pin(futures_util::stream::unfold(state, |mut st| async move {
        loop {
            if let Some(frame) = st.pending.pop_front() {
                return Some((Ok(frame), st));
            }
            if st.done {
                return None;
            }
            while let Some(text) = st.started.queue.pop_front() {
                st.chars += text.len();
                let frames = st.blocks.text(&text);
                st.pending.extend(frames);
            }
            if !st.pending.is_empty() {
                continue;
            }
            let next = match st.started.over.take() {
                Some(end) => Some(Message::End(end)),
                None => st.started.rx.recv().await,
            };
            match next {
                Some(Message::Event(Event::Update(TaskUpdate::Text(text)))) => {
                    st.started.queue.push_back(text);
                }
                Some(Message::Event(Event::Heartbeat { .. })) => {
                    st.pending
                        .push_back(frame("ping", &json!({ "type": "ping" })));
                }
                Some(Message::Event(_)) => {}
                Some(Message::End(Ok(outcome))) => {
                    st.done = true;
                    let usage = Usage {
                        input_tokens: st.prompt_tokens,
                        output_tokens: estimate(st.chars),
                        ..Usage::default()
                    };
                    let reason = match outcome.stop {
                        StopReason::MaxTokens => "max_tokens",
                        StopReason::Refusal => "refusal",
                        _ => "end_turn",
                    };
                    let closing = st.blocks.end(reason, usage);
                    st.pending.extend(closing);
                }
                Some(Message::End(Err(error))) => {
                    st.done = true;
                    st.pending
                        .push_back(stream_error(&Unsupported(error.to_string())));
                }
                None => {
                    st.done = true;
                    st.pending.push_back(stream_error(&Unsupported(
                        "the agent's task ended without an answer".to_owned(),
                    )));
                }
            }
        }
    }))
}

// ---------------------------------------------------------------------------------------
// What the request says.

/// How many conversation turns the request carries.
fn turns(body: &Value) -> usize {
    body.get("messages")
        .and_then(Value::as_array)
        .map_or(0, Vec::len)
}

/// The text of one message's content that is the person's (or the main agent's) words: a
/// string, or the text blocks that are not Claude Code's injected `<system-reminder>` context.
fn words_of(content: &Value) -> String {
    let texts: Vec<&str> = match content {
        Value::String(text) => vec![text.as_str()],
        Value::Array(blocks) => blocks
            .iter()
            .filter(|b| b.get("type").and_then(Value::as_str) == Some("text"))
            .filter_map(|b| b.get("text").and_then(Value::as_str))
            .collect(),
        _ => Vec::new(),
    };
    texts
        .into_iter()
        .map(str::trim)
        .filter(|t| !t.is_empty() && !t.starts_with("<system-reminder>"))
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// The task: the first user message's words, or for a follow-up the last user message's (what
/// the main agent said to continue it). `None` when there are none.
fn prompt_of(body: &Value, follow_up: bool) -> Option<String> {
    let mut users = body
        .get("messages")?
        .as_array()?
        .iter()
        .filter(|m| m.get("role").and_then(Value::as_str) == Some("user"))
        .map(|m| words_of(m.get("content").unwrap_or(&Value::Null)))
        .filter(|text| !text.is_empty());
    if follow_up {
        users.next_back()
    } else {
        users.next()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_task_is_the_subagents_prompt_without_claude_codes_injected_context() {
        let body = json!({"messages": [
            {"role": "user", "content": [
                {"type": "text", "text": "<system-reminder>\nCLAUDE.md\n</system-reminder>"},
                {"type": "text", "text": "Find every caller of rank()."}]},
            {"role": "assistant", "content": "Searching."},
            {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "t", "content": "x"}]},
            {"role": "user", "content": "Now the tests too."},
        ]});
        assert_eq!(
            prompt_of(&body, false).as_deref(),
            Some("Find every caller of rank().")
        );
        assert_eq!(
            prompt_of(&body, true).as_deref(),
            Some("Now the tests too."),
            "a follow-up continues with the latest words"
        );
        assert_eq!(prompt_of(&json!({"messages": []}), false), None);
        assert_eq!(turns(&body), 4);
    }
}
