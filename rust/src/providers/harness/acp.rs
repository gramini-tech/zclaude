//! A generic Agent Client Protocol (version 1) client over a child process's stdio.
//!
//! JSON-RPC 2.0, one message per line. The client hands a whole task to the agent
//! (`session/prompt`), streams its `session/update` notifications as [`TaskUpdate`]s, answers
//! the agent's `session/request_permission` from the task's [`Policy`], serves its
//! `fs/read_text_file` inside the session's roots when the policy reads, and fails cleanly:
//! a timeout, a dead child, an agent that needs a sign-in, a cancelled turn.
//!
//! What it never does: send a credential (it does not call `authenticate`; an agent that
//! wants a sign-in is reported as [`AcpError::SignInNeeded`] and the owner signs in through
//! the harness's terminal flow), write a file for the agent, or host a terminal. It advertises
//! exactly the capabilities it serves.
//!
//! The pipes are read and written on plain threads (the crate's tokio has no process
//! feature); the protocol loop is async on tokio channels, so a [`Transport`] can equally be
//! two in-memory channels (the tests' fake agent).

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tokio::sync::Notify;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use super::{Command, Policy, Task, TaskUpdate};

/// The protocol version spoken.
pub const PROTOCOL_VERSION: u64 = 1;

/// JSON-RPC error code an ACP agent uses for "authentication required".
const AUTH_REQUIRED: i64 = -32000;
/// JSON-RPC error code for a session the agent does not know.
const SESSION_NOT_FOUND: i64 = -32002;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;

/// Malformed lines in a row before the stream is judged not to be ACP at all.
const MAX_MALFORMED_RUN: usize = 50;
/// How much of the child's stderr is kept for an error message.
const STDERR_KEEP: usize = 2048;

// ---------------------------------------------------------------------------------------
// Errors and events.

/// Why an exchange with the agent failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AcpError {
    /// The agent wants the owner to sign in (JSON-RPC -32000). `methods` are the ids it
    /// advertised; the sign-in itself is the harness's terminal flow, never a token from here.
    #[error("sign in needed: {message}")]
    SignInNeeded {
        message: String,
        methods: Vec<String>,
    },
    /// The agent does not know the session (resume of a session that is gone).
    #[error("session not found: {0}")]
    SessionNotFound(String),
    /// The agent answered a request with an error.
    #[error("agent error {code}: {message}")]
    Rpc { code: i64, message: String },
    /// Nothing arrived for too long, or the whole task outran its deadline.
    #[error("timed out: {0}")]
    Timeout(String),
    /// The agent's process ended or its pipe closed; carries the tail of its stderr.
    #[error("the agent ended: {0}")]
    Died(String),
    /// The stream is not ACP version 1 (bad version, a reply of the wrong shape, no lines
    /// that parse).
    #[error("protocol error: {0}")]
    Protocol(String),
    /// The agent lacks a capability the call needs.
    #[error("unsupported by the agent: {0}")]
    Unsupported(String),
    /// The turn was cancelled.
    #[error("cancelled")]
    Cancelled,
}

/// What the client reports while a call runs.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Update(TaskUpdate),
    /// Nothing else has been reported for a heartbeat interval: a caller keeping an MCP or
    /// HTTP stream alive sends its own keep-alive now.
    Heartbeat {
        elapsed: Duration,
    },
}

/// Why a prompt turn ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StopReason {
    EndTurn,
    MaxTokens,
    MaxTurnRequests,
    Refusal,
    Cancelled,
    Other(String),
}

impl StopReason {
    fn parse(text: &str) -> Self {
        match text {
            "end_turn" => Self::EndTurn,
            "max_tokens" => Self::MaxTokens,
            "max_turn_requests" => Self::MaxTurnRequests,
            "refusal" => Self::Refusal,
            "cancelled" => Self::Cancelled,
            other => Self::Other(other.to_owned()),
        }
    }
}

/// A model an agent offers in a session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcpModel {
    pub id: String,
    pub name: Option<String>,
}

/// What `session/new` returned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionInfo {
    pub id: String,
    pub models: Vec<AcpModel>,
    pub current_model: Option<String>,
}

/// What a finished task left.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    pub session: String,
    pub text: String,
    pub stop: StopReason,
}

// ---------------------------------------------------------------------------------------
// Permission policy.

/// Whether a tool call of ACP `kind` may run under `policy`. Anything the table does not
/// name (including `other` and a call whose kind is unknown) is denied unless the policy
/// allows both writing and running, so a new kind is refused until someone decides on it.
#[must_use]
pub fn decide(policy: Policy, kind: &str) -> bool {
    match kind {
        "read" | "search" => policy.read,
        "fetch" => policy.search_web,
        "think" => true,
        "edit" | "delete" | "move" => policy.write,
        "execute" => policy.shell,
        _ => policy.write && policy.shell,
    }
}

/// The capabilities advertised at `initialize`: reading files only when the policy reads;
/// no write; no terminal (this client hosts none, the agent runs its own shell tool behind
/// a permission request).
#[must_use]
pub fn client_capabilities(policy: Policy) -> Value {
    json!({
        "fs": { "readTextFile": policy.read, "writeTextFile": false },
        "terminal": false,
    })
}

// ---------------------------------------------------------------------------------------
// Transport: lines in, lines out, and the child (if any) that owns them.

/// Kills the child (and the group it leads) when dropped.
struct ChildGuard(Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            use nix::sys::signal::{Signal, kill};
            use nix::unistd::Pid;
            let pid = i32::try_from(self.0.id()).unwrap_or(i32::MAX);
            let _ = kill(Pid::from_raw(-pid), Signal::SIGKILL);
        }
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Newline-delimited JSON in both directions.
pub struct Transport {
    /// `Some(line)` per line; `None` once the stream has ended.
    incoming: UnboundedReceiver<Option<String>>,
    outgoing: UnboundedSender<String>,
    stderr: Arc<Mutex<String>>,
    _guard: Option<ChildGuard>,
}

impl Transport {
    /// A transport over two channels (a fake agent, or any other carrier).
    #[must_use]
    pub fn from_channels(
        incoming: UnboundedReceiver<Option<String>>,
        outgoing: UnboundedSender<String>,
    ) -> Self {
        Self {
            incoming,
            outgoing,
            stderr: Arc::default(),
            _guard: None,
        }
    }

    /// Start `command` and speak to its stdio. Dropping the transport kills the child.
    ///
    /// # Errors
    ///
    /// The program could not be started.
    pub fn spawn(command: &Command) -> std::io::Result<Self> {
        let (program, args) = launch_line(command);
        let mut process = std::process::Command::new(&program);
        process
            .args(&args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if command.over_ssh.is_none() {
            for (key, value) in &command.env {
                process.env(key, value);
            }
        }
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            process.process_group(0);
        }
        let mut child = process.spawn()?;
        let broken = || std::io::Error::other("a child pipe was not captured");
        let stdin = child.stdin.take().ok_or_else(broken)?;
        let stdout = child.stdout.take().ok_or_else(broken)?;
        let stderr = child.stderr.take().ok_or_else(broken)?;

        let (in_tx, in_rx) = unbounded_channel::<Option<String>>();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if in_tx.send(Some(line)).is_err() {
                    return;
                }
            }
            let _ = in_tx.send(None);
        });

        let (out_tx, mut out_rx) = unbounded_channel::<String>();
        std::thread::spawn(move || {
            let mut stdin = stdin;
            while let Some(line) = out_rx.blocking_recv() {
                if stdin.write_all(line.as_bytes()).is_err()
                    || stdin.write_all(b"\n").is_err()
                    || stdin.flush().is_err()
                {
                    return;
                }
            }
        });

        let tail: Arc<Mutex<String>> = Arc::default();
        let keep = Arc::clone(&tail);
        std::thread::spawn(move || {
            for line in BufReader::new(stderr).lines() {
                let Ok(line) = line else { break };
                if let Ok(mut held) = keep.lock() {
                    held.push_str(&line);
                    held.push('\n');
                    if held.len() > STDERR_KEEP {
                        let mut cut = held.len() - STDERR_KEEP;
                        while !held.is_char_boundary(cut) {
                            cut += 1;
                        }
                        held.drain(..cut);
                    }
                }
            }
        });

        Ok(Self {
            incoming: in_rx,
            outgoing: out_tx,
            stderr: tail,
            _guard: Some(ChildGuard(child)),
        })
    }

    fn stderr_tail(&self) -> String {
        self.stderr
            .lock()
            .map(|s| s.trim().to_owned())
            .unwrap_or_default()
    }
}

/// The program and arguments that start a harness command: itself, or over the owner's ssh
/// link to another machine with the login's environment set there.
#[must_use]
pub fn launch_line(command: &Command) -> (String, Vec<String>) {
    let Some(host) = &command.over_ssh else {
        return (command.program.clone(), command.args.clone());
    };
    let mut remote = String::new();
    for (key, value) in &command.env {
        remote.push_str(key);
        remote.push('=');
        remote.push_str(&crate::model::proc::sh_quote(value));
        remote.push(' ');
    }
    remote.push_str(&crate::model::proc::sh_quote(&command.program));
    for arg in &command.args {
        remote.push(' ');
        remote.push_str(&crate::model::proc::sh_quote(arg));
    }
    (
        "ssh".to_owned(),
        vec![
            "-o".to_owned(),
            "BatchMode=yes".to_owned(),
            host.clone(),
            remote,
        ],
    )
}

// ---------------------------------------------------------------------------------------
// Configuration and cancel.

/// How a client behaves.
#[derive(Debug, Clone)]
pub struct Config {
    pub policy: Policy,
    /// Directories the agent may read through `fs/read_text_file` (the session's cwd and its
    /// added directories).
    pub roots: Vec<PathBuf>,
    /// The limit on any call other than a prompt, and on each silence within a prompt.
    pub idle_timeout: Duration,
    /// The limit on a whole prompt turn; `None`: only the silence limit applies.
    pub deadline: Option<Duration>,
    /// Interval of [`Event::Heartbeat`] while a prompt runs.
    pub heartbeat: Duration,
    /// How long a cancelled turn may take to end before it is abandoned.
    pub cancel_grace: Duration,
}

impl Config {
    #[must_use]
    pub fn new(policy: Policy, roots: Vec<PathBuf>) -> Self {
        Self {
            policy,
            roots,
            idle_timeout: Duration::from_secs(120),
            deadline: None,
            heartbeat: Duration::from_secs(15),
            cancel_grace: Duration::from_secs(5),
        }
    }
}

/// Asks a running turn to stop; cloned to whoever may cancel.
#[derive(Debug, Clone, Default)]
pub struct CancelToken {
    flag: Arc<AtomicBool>,
    notify: Arc<Notify>,
}

impl CancelToken {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.flag.store(true, Ordering::SeqCst);
        self.notify.notify_one();
    }

    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.flag.load(Ordering::SeqCst)
    }
}

/// How one call waits.
struct Wait<'a> {
    idle: Duration,
    deadline: Option<Duration>,
    heartbeat: Option<Duration>,
    /// The token and the session its `session/cancel` names.
    cancel: Option<(&'a CancelToken, &'a str)>,
}

// ---------------------------------------------------------------------------------------
// The client.

/// One ACP connection. Calls run one at a time; the agent's own requests (permission, file
/// reads) are answered inside whichever call is waiting.
pub struct Client {
    transport: Transport,
    config: Config,
    next_id: u64,
    load_session: bool,
    auth_methods: Vec<String>,
    /// Tool call id to (kind, title), so a permission request that names only an id is judged
    /// by what the call is.
    tools: HashMap<String, (String, String)>,
    /// A `session/load` is replaying history: updates are not this turn's.
    replaying: bool,
    cancelling: bool,
    text: String,
    malformed_run: usize,
}

impl Client {
    #[must_use]
    pub fn new(transport: Transport, config: Config) -> Self {
        Self {
            transport,
            config,
            next_id: 1,
            load_session: false,
            auth_methods: Vec::new(),
            tools: HashMap::new(),
            replaying: false,
            cancelling: false,
            text: String::new(),
            malformed_run: 0,
        }
    }

    fn died(&self) -> AcpError {
        let tail = self.transport.stderr_tail();
        AcpError::Died(if tail.is_empty() {
            "its output closed".to_owned()
        } else {
            tail
        })
    }

    fn send(&self, message: &Value) -> Result<(), AcpError> {
        self.transport
            .outgoing
            .send(message.to_string())
            .map_err(|_| self.died())
    }

    fn quiet() -> impl FnMut(Event) {
        |_| {}
    }

    fn short_wait(&self) -> Wait<'static> {
        Wait {
            idle: self.config.idle_timeout,
            deadline: Some(self.config.idle_timeout),
            heartbeat: None,
            cancel: None,
        }
    }

    /// `initialize`: version, capabilities, and whether the agent can load a session.
    ///
    /// # Errors
    ///
    /// The agent does not speak version 1, did not answer, or died.
    pub async fn initialize(&mut self) -> Result<(), AcpError> {
        let params = json!({
            "protocolVersion": PROTOCOL_VERSION,
            "clientCapabilities": client_capabilities(self.config.policy),
            "clientInfo": {
                "name": "zclaude",
                "title": "zclaude",
                "version": env!("CARGO_PKG_VERSION"),
            },
        });
        let wait = self.short_wait();
        let result = self
            .call("initialize", params, &wait, &mut Self::quiet())
            .await?;
        let version = result.get("protocolVersion").and_then(Value::as_u64);
        if version != Some(PROTOCOL_VERSION) {
            return Err(AcpError::Protocol(format!(
                "the agent speaks protocol {version:?}, not {PROTOCOL_VERSION}"
            )));
        }
        self.load_session = result
            .pointer("/agentCapabilities/loadSession")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        self.auth_methods = result
            .get("authMethods")
            .and_then(Value::as_array)
            .map(|methods| {
                methods
                    .iter()
                    .filter_map(|m| m.get("id").and_then(Value::as_str).map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        Ok(())
    }

    /// `session/new` in `cwd`.
    ///
    /// # Errors
    ///
    /// [`AcpError::SignInNeeded`] when the agent has no login; others as for any call.
    pub async fn new_session(&mut self, cwd: &Path) -> Result<SessionInfo, AcpError> {
        let params = json!({ "cwd": cwd.to_string_lossy(), "mcpServers": [] });
        let wait = self.short_wait();
        let result = self
            .call("session/new", params, &wait, &mut Self::quiet())
            .await?;
        let id = result
            .get("sessionId")
            .and_then(Value::as_str)
            .ok_or_else(|| AcpError::Protocol("session/new returned no sessionId".to_owned()))?
            .to_owned();
        let (models, current_model) = parse_models(&result);
        Ok(SessionInfo {
            id,
            models,
            current_model,
        })
    }

    /// `session/load`: continue a session. The history the agent replays is dropped.
    ///
    /// # Errors
    ///
    /// [`AcpError::Unsupported`] when the agent cannot load sessions,
    /// [`AcpError::SessionNotFound`] when it no longer has this one.
    pub async fn load_session(&mut self, id: &str, cwd: &Path) -> Result<(), AcpError> {
        if !self.load_session {
            return Err(AcpError::Unsupported("session/load".to_owned()));
        }
        let params = json!({ "sessionId": id, "cwd": cwd.to_string_lossy(), "mcpServers": [] });
        let wait = self.short_wait();
        self.replaying = true;
        let result = self
            .call("session/load", params, &wait, &mut Self::quiet())
            .await;
        self.replaying = false;
        result.map(|_| ())
    }

    /// `session/set_model`.
    ///
    /// # Errors
    ///
    /// The agent refused the model.
    pub async fn set_model(&mut self, session: &str, model: &str) -> Result<(), AcpError> {
        let params = json!({ "sessionId": session, "modelId": model });
        let wait = self.short_wait();
        self.call("session/set_model", params, &wait, &mut Self::quiet())
            .await
            .map(|_| ())
    }

    /// `session/prompt`: one whole turn. Progress goes to `sink`; the returned outcome has the
    /// turn's text. A cancelled turn is [`AcpError::Cancelled`].
    ///
    /// # Errors
    ///
    /// Timeout, a dead agent, a sign-in needed, a cancellation.
    pub async fn prompt(
        &mut self,
        session: &str,
        text: &str,
        cancel: &CancelToken,
        sink: &mut dyn FnMut(Event),
    ) -> Result<Outcome, AcpError> {
        self.text.clear();
        self.cancelling = false;
        let params = json!({
            "sessionId": session,
            "prompt": [{ "type": "text", "text": text }],
        });
        let wait = Wait {
            idle: self.config.idle_timeout,
            deadline: self.config.deadline,
            heartbeat: Some(self.config.heartbeat),
            cancel: Some((cancel, session)),
        };
        let result = self.call("session/prompt", params, &wait, sink).await?;
        let stop = StopReason::parse(
            result
                .get("stopReason")
                .and_then(Value::as_str)
                .unwrap_or("end_turn"),
        );
        if stop == StopReason::Cancelled {
            return Err(AcpError::Cancelled);
        }
        Ok(Outcome {
            session: session.to_owned(),
            text: std::mem::take(&mut self.text),
            stop,
        })
    }

    /// Send a request and serve the stream until its answer arrives.
    async fn call(
        &mut self,
        method: &str,
        params: Value,
        wait: &Wait<'_>,
        sink: &mut dyn FnMut(Event),
    ) -> Result<Value, AcpError> {
        let id = self.next_id;
        self.next_id += 1;
        self.send(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))?;

        let started = Instant::now();
        let hb = wait.heartbeat.unwrap_or(Duration::from_secs(3600));
        let mut beat = tokio::time::interval_at(tokio::time::Instant::now() + hb, hb);
        let mut hard_stop = wait.deadline.map(|d| tokio::time::Instant::now() + d);
        let mut idle = wait.idle;
        // The silence runs from the last line the agent sent: a heartbeat of ours is not news.
        let mut last_heard = tokio::time::Instant::now();
        let far = Duration::from_secs(86_400 * 365);

        loop {
            let silence = tokio::time::sleep_until(last_heard + idle);
            let deadline = tokio::time::sleep_until(
                hard_stop.unwrap_or_else(|| tokio::time::Instant::now() + far),
            );
            let cancelling = self.cancelling;
            let asked = async {
                match wait.cancel {
                    Some((token, _)) if !cancelling => {
                        if !token.is_cancelled() {
                            token.notify.notified().await;
                        }
                    }
                    _ => std::future::pending::<()>().await,
                }
            };
            tokio::select! {
                line = self.transport.incoming.recv() => match line {
                    None | Some(None) => return Err(self.died()),
                    Some(Some(line)) => {
                        last_heard = tokio::time::Instant::now();
                        if let Some(done) = self.handle(&line, id, sink)? {
                            return done;
                        }
                    }
                },
                () = silence => {
                    return Err(if self.cancelling {
                        AcpError::Cancelled
                    } else {
                        AcpError::Timeout(format!("{method}: no message for {idle:?}"))
                    });
                }
                () = deadline, if hard_stop.is_some() => {
                    return Err(if self.cancelling {
                        AcpError::Cancelled
                    } else {
                        AcpError::Timeout(format!("{method}: over its {:?} limit", wait.deadline))
                    });
                }
                _ = beat.tick(), if wait.heartbeat.is_some() => {
                    sink(Event::Heartbeat { elapsed: started.elapsed() });
                }
                () = asked => {
                    if let Some((_, session)) = wait.cancel {
                        self.cancelling = true;
                        self.send(&json!({
                            "jsonrpc": "2.0",
                            "method": "session/cancel",
                            "params": { "sessionId": session },
                        }))?;
                        idle = self.config.cancel_grace;
                        last_heard = tokio::time::Instant::now();
                        hard_stop = Some(tokio::time::Instant::now() + self.config.cancel_grace);
                    }
                }
            }
        }
    }

    /// One line from the agent. `Ok(Some(..))` is the answer to request `id`.
    fn handle(
        &mut self,
        line: &str,
        id: u64,
        sink: &mut dyn FnMut(Event),
    ) -> Result<Option<Result<Value, AcpError>>, AcpError> {
        if line.trim().is_empty() {
            return Ok(None);
        }
        let Some(message) = serde_json::from_str::<Value>(line)
            .ok()
            .filter(Value::is_object)
        else {
            self.malformed_run += 1;
            tracing::warn!(line = %line.chars().take(120).collect::<String>(), "a line from the agent is not JSON-RPC");
            if self.malformed_run > MAX_MALFORMED_RUN {
                return Err(AcpError::Protocol(
                    "the agent's output is not JSON-RPC".to_owned(),
                ));
            }
            return Ok(None);
        };
        self.malformed_run = 0;

        let method = message.get("method").and_then(Value::as_str);
        let reply_to = message.get("id");
        match (method, reply_to) {
            (Some(method), Some(request_id)) => {
                let params = message.get("params").cloned().unwrap_or(Value::Null);
                self.answer(method, request_id, &params, sink)?;
                Ok(None)
            }
            (Some("session/update"), None) => {
                if let Some(params) = message.get("params") {
                    self.on_update(params, sink);
                }
                Ok(None)
            }
            (None, Some(answered)) if answered.as_u64() == Some(id) => {
                if let Some(error) = message.get("error") {
                    return Ok(Some(Err(self.rpc_error(error))));
                }
                Ok(Some(Ok(message
                    .get("result")
                    .cloned()
                    .unwrap_or(Value::Null))))
            }
            // An answer to nothing we are waiting on, or a message of no shape.
            _ => Ok(None),
        }
    }

    fn rpc_error(&self, error: &Value) -> AcpError {
        let code = error.get("code").and_then(Value::as_i64).unwrap_or(0);
        let message = error
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        match code {
            AUTH_REQUIRED => AcpError::SignInNeeded {
                message,
                methods: self.auth_methods.clone(),
            },
            SESSION_NOT_FOUND => AcpError::SessionNotFound(message),
            _ => AcpError::Rpc { code, message },
        }
    }

    /// A `session/update` notification.
    fn on_update(&mut self, params: &Value, sink: &mut dyn FnMut(Event)) {
        if self.replaying {
            return;
        }
        let Some(update) = params.get("update") else {
            return;
        };
        let kind = update.get("sessionUpdate").and_then(Value::as_str);
        match kind {
            Some("agent_message_chunk") => {
                if let Some(text) = update
                    .pointer("/content/text")
                    .and_then(Value::as_str)
                    .filter(|_| {
                        update.pointer("/content/type").and_then(Value::as_str) == Some("text")
                    })
                {
                    self.text.push_str(text);
                    sink(Event::Update(TaskUpdate::Text(text.to_owned())));
                }
            }
            Some("tool_call" | "tool_call_update") => {
                let Some(call_id) = update.get("toolCallId").and_then(Value::as_str) else {
                    return;
                };
                let entry = self.tools.entry(call_id.to_owned()).or_default();
                if let Some(k) = update.get("kind").and_then(Value::as_str) {
                    k.clone_into(&mut entry.0);
                }
                if let Some(t) = update.get("title").and_then(Value::as_str) {
                    t.clone_into(&mut entry.1);
                }
                let name = if entry.1.is_empty() {
                    call_id.to_owned()
                } else {
                    entry.1.clone()
                };
                if let Some(status) = update.get("status").and_then(Value::as_str) {
                    sink(Event::Update(TaskUpdate::Tool {
                        name,
                        status: status.to_owned(),
                    }));
                }
            }
            _ => {}
        }
    }

    /// A request from the agent: permission, a file read, or something this client does not
    /// serve.
    fn answer(
        &mut self,
        method: &str,
        request_id: &Value,
        params: &Value,
        sink: &mut dyn FnMut(Event),
    ) -> Result<(), AcpError> {
        let reply = match method {
            "session/request_permission" => Ok(self.permission(params, sink)),
            "fs/read_text_file" => self.read_file(params),
            other => Err((
                METHOD_NOT_FOUND,
                format!("{other} is not served by this client"),
            )),
        };
        let message = match reply {
            Ok(result) => json!({ "jsonrpc": "2.0", "id": request_id, "result": result }),
            Err((code, message)) => json!({
                "jsonrpc": "2.0",
                "id": request_id,
                "error": { "code": code, "message": message },
            }),
        };
        self.send(&message)
    }

    /// Answer `session/request_permission` from the policy.
    fn permission(&mut self, params: &Value, sink: &mut dyn FnMut(Event)) -> Value {
        if self.cancelling {
            return json!({ "outcome": { "outcome": "cancelled" } });
        }
        let call = params.get("toolCall").unwrap_or(&Value::Null);
        let call_id = call.get("toolCallId").and_then(Value::as_str).unwrap_or("");
        let known = self.tools.get(call_id);
        let kind = call
            .get("kind")
            .and_then(Value::as_str)
            .or_else(|| known.map(|(k, _)| k.as_str()).filter(|k| !k.is_empty()))
            .unwrap_or("other");
        let title = call
            .get("title")
            .and_then(Value::as_str)
            .or_else(|| known.map(|(_, t)| t.as_str()).filter(|t| !t.is_empty()))
            .unwrap_or(kind)
            .to_owned();
        let granted = decide(self.config.policy, kind);

        let options = params
            .get("options")
            .and_then(Value::as_array)
            .map_or(&[][..], Vec::as_slice);
        let pick = |kinds: &[&str]| {
            kinds.iter().find_map(|wanted| {
                options.iter().find_map(|o| {
                    (o.get("kind").and_then(Value::as_str) == Some(wanted))
                        .then(|| o.get("optionId").and_then(Value::as_str))
                        .flatten()
                })
            })
        };
        // Only a once-only allow is ever chosen: "allow always" would outlive the policy.
        let chosen = if granted {
            pick(&["allow_once"])
        } else {
            pick(&["reject_once", "reject_always"])
        };
        sink(Event::Update(TaskUpdate::Permission {
            tool: title,
            granted: granted && chosen.is_some(),
        }));
        match chosen {
            Some(option) => json!({ "outcome": { "outcome": "selected", "optionId": option } }),
            None => json!({ "outcome": { "outcome": "cancelled" } }),
        }
    }

    /// Serve `fs/read_text_file` inside the roots, when the policy reads.
    fn read_file(&self, params: &Value) -> Result<Value, (i64, String)> {
        if !self.config.policy.read {
            return Err((
                INVALID_PARAMS,
                "reading is not allowed for this task".to_owned(),
            ));
        }
        let path = params
            .get("path")
            .and_then(Value::as_str)
            .ok_or((INVALID_PARAMS, "no path".to_owned()))?;
        let real =
            std::fs::canonicalize(path).map_err(|e| (SESSION_NOT_FOUND, format!("{path}: {e}")))?;
        let inside = self
            .config
            .roots
            .iter()
            .filter_map(|r| std::fs::canonicalize(r).ok())
            .any(|root| real.starts_with(root));
        if !inside {
            return Err((
                INVALID_PARAMS,
                format!("{path} is outside the session's roots"),
            ));
        }
        let text = std::fs::read_to_string(&real)
            .map_err(|e| (SESSION_NOT_FOUND, format!("{path}: {e}")))?;
        let line = params
            .get("line")
            .and_then(Value::as_u64)
            .unwrap_or(1)
            .max(1);
        let skip = usize::try_from(line - 1).unwrap_or(usize::MAX);
        let limit = params
            .get("limit")
            .and_then(Value::as_u64)
            .map_or(usize::MAX, |l| usize::try_from(l).unwrap_or(usize::MAX));
        let content: String = text.split_inclusive('\n').skip(skip).take(limit).collect();
        Ok(json!({ "content": content }))
    }
}

/// The models a `session/new` result lists: the `models.availableModels` form, or a
/// `configOptions` entry whose category is `model`.
fn parse_models(result: &Value) -> (Vec<AcpModel>, Option<String>) {
    let mut models = Vec::new();
    let mut current = None;
    if let Some(list) = result
        .pointer("/models/availableModels")
        .and_then(Value::as_array)
    {
        for m in list {
            if let Some(id) = m.get("modelId").and_then(Value::as_str) {
                models.push(AcpModel {
                    id: id.to_owned(),
                    name: m.get("name").and_then(Value::as_str).map(str::to_owned),
                });
            }
        }
        current = result
            .pointer("/models/currentModelId")
            .and_then(Value::as_str)
            .map(str::to_owned);
    }
    if models.is_empty()
        && let Some(options) = result.get("configOptions").and_then(Value::as_array)
    {
        for option in options {
            let is_model = option.get("category").and_then(Value::as_str) == Some("model")
                || option.get("id").and_then(Value::as_str) == Some("model");
            if !is_model {
                continue;
            }
            current = option
                .get("currentValue")
                .and_then(Value::as_str)
                .map(str::to_owned);
            for entry in option
                .get("options")
                .and_then(Value::as_array)
                .map_or(&[][..], Vec::as_slice)
            {
                if let Some(id) = entry.get("value").and_then(Value::as_str) {
                    models.push(AcpModel {
                        id: id.to_owned(),
                        name: entry.get("name").and_then(Value::as_str).map(str::to_owned),
                    });
                }
            }
        }
    }
    (models, current)
}

// ---------------------------------------------------------------------------------------
// Whole tasks.

/// Hand one whole task to the agent behind `transport`: initialize, a new session (or a
/// loaded one for `task.resume`), the model when the task names one, the prompt. Progress
/// goes to `sink` (the session id first, then text, tools, permissions, heartbeats, and
/// last `Done` or `Failed`).
///
/// # Errors
///
/// Anything the exchange failed on; `Failed` has been sent to `sink` too.
pub async fn run_task(
    transport: Transport,
    config: Config,
    task: &Task,
    cancel: &CancelToken,
    sink: &mut dyn FnMut(Event),
) -> Result<Outcome, AcpError> {
    let mut client = Client::new(transport, config);
    let result = drive(&mut client, task, cancel, sink).await;
    match &result {
        Ok(outcome) => sink(Event::Update(TaskUpdate::Done {
            text: outcome.text.clone(),
        })),
        Err(error) => sink(Event::Update(TaskUpdate::Failed(error.to_string()))),
    }
    result
}

async fn drive(
    client: &mut Client,
    task: &Task,
    cancel: &CancelToken,
    sink: &mut dyn FnMut(Event),
) -> Result<Outcome, AcpError> {
    client.initialize().await?;
    let session = if let Some(previous) = &task.resume {
        client.load_session(previous, &task.cwd).await?;
        previous.clone()
    } else {
        let info = client.new_session(&task.cwd).await?;
        if let Some(model) = &task.model
            && info.current_model.as_deref() != Some(model)
        {
            client.set_model(&info.id, model).await?;
        }
        info.id
    };
    if let (Some(model), Some(_)) = (&task.model, &task.resume) {
        client.set_model(&session, model).await?;
    }
    sink(Event::Update(TaskUpdate::Session(session.clone())));
    client.prompt(&session, &task.prompt, cancel, sink).await
}

/// The models an agent offers a login: start it, open a session in `cwd`, read the list, drop
/// the process. Blocking, on its own thread and runtime (callable from any thread).
///
/// # Errors
///
/// The agent could not be started or asked, or needs a sign-in.
pub fn list_models(command: &Command, cwd: &Path) -> Result<Vec<AcpModel>, String> {
    let command = command.clone();
    let cwd = cwd.to_path_buf();
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .map_err(|e| e.to_string())?;
        runtime.block_on(async {
            let transport = Transport::spawn(&command).map_err(|e| e.to_string())?;
            let mut config = Config::new(Policy::RESEARCH, vec![cwd.clone()]);
            config.idle_timeout = Duration::from_secs(30);
            let mut client = Client::new(transport, config);
            client.initialize().await.map_err(|e| e.to_string())?;
            let info = client.new_session(&cwd).await.map_err(|e| e.to_string())?;
            Ok(info.models)
        })
    })
    .join()
    .map_err(|_| "the model listing thread panicked".to_owned())?
}

#[cfg(test)]
#[path = "acp_tests.rs"]
mod tests;
