//! The Agent Client Protocol (version 1) over a child process's stdio: JSON-RPC 2.0, one
//! message a line. This is the wire and nothing else: it sends requests, hands the agent's
//! notifications and requests to whoever leads the session ([`Client::heard`]), and fails
//! cleanly on a timeout, a dead child, a stream that is not ACP, or an agent that wants a
//! sign-in. What a notification means, and who answers a permission request, is decided in
//! `super`.
//!
//! The pipes are read and written on plain threads (the crate's tokio has no process feature).
//! Lines are routed by [`Client::heard`], so a long `session/prompt` and the agent's own
//! requests in the middle of it never hold each other up: whoever waits for an answer listens
//! for the agent's messages meanwhile.

use std::collections::{HashMap, VecDeque};
use std::ffi::OsString;
use std::io::{BufRead as _, BufReader, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::sync::oneshot;

use crate::native::mcp::{How, Server};

/// The protocol version spoken.
pub const PROTOCOL_VERSION: u64 = 1;

/// JSON-RPC error code an ACP agent uses for "authentication required".
pub const AUTH_REQUIRED: i64 = -32000;
/// JSON-RPC error code for a session or a file the agent does not have.
pub const NOT_FOUND: i64 = -32002;
pub const METHOD_NOT_FOUND: i64 = -32601;

/// Malformed lines in a row before the stream is judged not to be ACP at all.
const MAX_MALFORMED_RUN: usize = 50;
/// How long a child that ended is waited for to finish its last words.
const LAST_WORDS: Duration = Duration::from_millis(500);
/// How much of the child's stderr is kept for an error message.
const STDERR_KEEP: usize = 2048;
/// How long a call has that any well-behaved agent answers at once.
const SHORT: Duration = Duration::from_secs(120);

/// How long an agent whose input has closed may take to go before it is killed. More than
/// `cdeck keep` gives what it started.
const LINGER: Duration = Duration::from_secs(3);

/// Why an exchange with the agent failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AcpError {
    /// The agent wants the person to sign in (JSON-RPC -32000). `methods` are the ids it
    /// advertised; the sign-in itself is the row's own command, never a token from here.
    #[error("sign in needed: {message}")]
    SignInNeeded {
        message: String,
        methods: Vec<String>,
    },
    /// The agent does not have the session or the file (JSON-RPC -32002).
    #[error("not found: {0}")]
    NotFound(String),
    /// The agent answered a request with an error.
    #[error("agent error {code}: {message}")]
    Rpc { code: i64, message: String },
    /// Nothing arrived for too long, or a call outran its limit.
    #[error("timed out: {0}")]
    Timeout(String),
    /// The agent's process ended or its pipe closed; carries the tail of its stderr.
    #[error("the agent ended: {0}")]
    Died(String),
    /// The stream is not ACP version 1 (bad version, a reply of the wrong shape, no lines
    /// that parse).
    #[error("protocol error: {0}")]
    Protocol(String),
    /// The turn was cancelled.
    #[error("cancelled")]
    Cancelled,
}

impl AcpError {
    /// The error of an answer that came with one.
    #[must_use]
    pub fn of(code: i64, message: &str, auth_methods: &[String]) -> Self {
        match code {
            AUTH_REQUIRED => Self::SignInNeeded {
                message: message.to_owned(),
                methods: auth_methods.to_vec(),
            },
            NOT_FOUND => Self::NotFound(message.to_owned()),
            _ => Self::Rpc {
                code,
                message: message.to_owned(),
            },
        }
    }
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
    #[must_use]
    pub fn parse(text: &str) -> Self {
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

/// What the agent's `initialize` answer says of it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AgentInfo {
    pub name: String,
    pub version: Option<String>,
    pub skills: Skills,
    /// The ids of the ways it can be signed in, with their names.
    pub auth_methods: Vec<(String, String)>,
}

/// What an agent can do, as `initialize` says of it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Skills(u8);

impl Skills {
    /// It can `session/load` a session it kept.
    pub const LOAD: Self = Self(1 << 0);
    /// It takes image blocks in a prompt.
    pub const IMAGES: Self = Self(1 << 1);
    /// It connects HTTP MCP servers a client passes; without it only stdio ones are.
    pub const HTTP_MCP: Self = Self(1 << 2);
    /// It takes a system text beside its own, appended.
    pub const SYSTEM_PROMPT: Self = Self(1 << 3);

    #[must_use]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    #[must_use]
    pub const fn has(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }
}

/// A model an agent offers in a session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcpModel {
    pub id: String,
    pub name: Option<String>,
}

/// One option a session can be set with, as `configOptions` lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigOption {
    pub id: String,
    pub name: String,
    pub category: Option<String>,
    /// Its value now.
    pub value: String,
    /// Each value it may take, with its label.
    pub choices: Vec<(String, String)>,
}

/// What `session/new` or `session/load` answered, besides the session.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionInfo {
    pub models: Vec<AcpModel>,
    pub current_model: Option<String>,
    pub options: Vec<ConfigOption>,
}

/// A request sent, whose answer is waited for by its holder.
pub struct Request {
    method: String,
    reply: oneshot::Receiver<Result<Value, AcpError>>,
}

impl Request {
    /// The agent's answer, once. A limit is how long it may be silent before the request is
    /// given up.
    pub async fn answered(&mut self, limit: Duration) -> Result<Value, AcpError> {
        match tokio::time::timeout(limit, &mut self.reply).await {
            Ok(Ok(answer)) => answer,
            // The reader is gone with the stream: it ended while this waited.
            Ok(Err(_)) => Err(AcpError::Died(String::new())),
            Err(_) => Err(AcpError::Timeout(self.method.clone())),
        }
    }
}

/// One message from the agent that is not the answer to a request of ours.
#[derive(Debug, Clone, PartialEq)]
pub enum Heard {
    /// A notification, whole.
    Note(Value),
    /// A request of the agent's: a permission, a file, something else.
    Ask {
        id: Value,
        method: String,
        params: Value,
    },
    /// The stream ended. The error says why, where it is more than the agent going away.
    Gone(AcpError),
}

/// How to start the agent: the row's program and arguments, in the session's folder, with the
/// login's variable set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Launch {
    pub program: PathBuf,
    pub args: Vec<String>,
    /// The person's own shell's variables; none means this process's are inherited.
    pub shell: Vec<(OsString, OsString)>,
    /// Set on top of those (the login's isolation).
    pub env: Vec<(String, String)>,
    pub cwd: PathBuf,
}

impl Launch {
    /// The process as it is started: in its own group, so that whatever it starts ends with it.
    #[must_use]
    pub fn command(&self) -> Command {
        let mut command = Command::new(&self.program);
        command.args(&self.args).current_dir(&self.cwd);
        if !self.shell.is_empty() {
            command.env_clear().envs(self.shell.iter().cloned());
        }
        command.envs(self.env.iter().cloned());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt as _;
            command.process_group(0);
        }
        command
    }
}

/// Newline-delimited JSON in both directions, and the child that speaks it. Dropping it closes
/// the child's input, which ends a program that speaks a protocol (and `cdeck keep` then ends
/// all that it started); what is still there after [`LINGER`] is killed. The fields drop in this
/// order, so the input closes first.
pub struct Transport {
    incoming: UnboundedReceiver<Option<String>>,
    outgoing: UnboundedSender<String>,
    stderr: Arc<Mutex<String>>,
    _child: Option<ChildGuard>,
}

impl Transport {
    /// A transport over two channels (a fake agent, or any other carrier): `None` on the
    /// incoming channel ends it.
    #[must_use]
    #[cfg(test)]
    pub fn from_channels(
        incoming: UnboundedReceiver<Option<String>>,
        outgoing: UnboundedSender<String>,
    ) -> Self {
        Self {
            incoming,
            outgoing,
            stderr: Arc::default(),
            _child: None,
        }
    }

    /// Start the command and speak to its stdio.
    ///
    /// # Errors
    ///
    /// The program could not be started, or a pipe of its own was not there.
    pub fn spawn(command: &mut Command) -> std::io::Result<Self> {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let broken = || std::io::Error::other("a child pipe was not captured");
        let (stdin, stdout, stderr) = (
            child.stdin.take().ok_or_else(broken)?,
            child.stdout.take().ok_or_else(broken)?,
            child.stderr.take().ok_or_else(broken)?,
        );
        let (in_tx, in_rx) = unbounded_channel::<Option<String>>();
        let (complained, complaints) = std::sync::mpsc::channel::<()>();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if in_tx.send(Some(line)).is_err() {
                    return;
                }
            }
            // What it said on its errors as it died is read by another thread: that one ends first,
            // unless something the child started holds the pipe.
            let _ = complaints.recv_timeout(LAST_WORDS);
            let _ = in_tx.send(None);
        });
        let (out_tx, mut out_rx) = unbounded_channel::<String>();
        std::thread::spawn(move || {
            let mut stdin = stdin;
            while let Some(line) = out_rx.blocking_recv() {
                let said = stdin
                    .write_all(line.as_bytes())
                    .and_then(|()| stdin.write_all(b"\n"))
                    .and_then(|()| stdin.flush());
                if said.is_err() {
                    return;
                }
            }
        });
        let tail: Arc<Mutex<String>> = Arc::default();
        let keep = Arc::clone(&tail);
        std::thread::spawn(move || {
            // Dropped at the end, which is what the reader of the answers waits for.
            let _complained = complained;
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                if let Ok(mut held) = keep.lock() {
                    held.push_str(&line);
                    held.push('\n');
                    let over = held.len().saturating_sub(STDERR_KEEP);
                    if over > 0 {
                        let mut cut = over;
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
            _child: Some(ChildGuard(Some(child))),
        })
    }

    /// The last of what the child said on its errors, as a fault may quote it.
    #[must_use]
    pub fn last_words(&self) -> String {
        self.stderr
            .lock()
            .map(|words| words.trim().to_owned())
            .unwrap_or_default()
    }
}

/// The child, ended when this is dropped.
struct ChildGuard(Option<Child>);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some(child) = self.0.take() {
            std::thread::spawn(move || end(child));
        }
    }
}

/// Wait for the child to go by itself, then kill it and the group it leads.
fn end(mut child: Child) {
    let until = Instant::now() + LINGER;
    while Instant::now() < until {
        if !matches!(child.try_wait(), Ok(None)) {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    #[cfg(unix)]
    {
        use nix::sys::signal::{Signal, kill};
        use nix::unistd::Pid;
        // 0 and 1 would be this process's own group and everything.
        if let Some(pid) = i32::try_from(child.id()).ok().filter(|pid| *pid > 1) {
            let _ = kill(Pid::from_raw(-pid), Signal::SIGKILL);
        }
    }
    let _ = child.kill();
    if let Err(error) = child.wait() {
        tracing::warn!(%error, "an agent's process could not be waited for");
    }
}

type Waiting = HashMap<u64, oneshot::Sender<Result<Value, AcpError>>>;

/// One connection to an agent. Requests may be in flight together; the agent's own messages
/// come out of [`Client::heard`], in the order they arrived.
pub struct Client {
    transport: Transport,
    /// Where the answer to each request of ours goes, by id.
    waiting: Arc<Mutex<Waiting>>,
    next_id: AtomicU64,
    /// What was heard while a call waited, to be given in its turn.
    held: VecDeque<Heard>,
    /// `Gone` was given already.
    ended: bool,
    malformed_run: usize,
    auth_methods: Vec<String>,
    last_heard: Instant,
    /// How long a call waits for its answer.
    short: Duration,
}

impl Client {
    #[must_use]
    pub fn new(transport: Transport) -> Self {
        Self {
            transport,
            waiting: Arc::default(),
            next_id: AtomicU64::new(1),
            held: VecDeque::new(),
            ended: false,
            malformed_run: 0,
            auth_methods: Vec::new(),
            last_heard: Instant::now(),
            short: SHORT,
        }
    }

    /// `initialize`: the agent's name, version and capabilities. It advertises exactly what
    /// this harness serves: files read and written through the gate, no terminal.
    ///
    /// # Errors
    ///
    /// The agent does not speak version 1, did not answer, or died.
    pub async fn initialize(&mut self) -> Result<AgentInfo, AcpError> {
        let params = json!({
            "protocolVersion": PROTOCOL_VERSION,
            "clientCapabilities": {
                "fs": { "readTextFile": true, "writeTextFile": true },
                "terminal": false,
            },
            "clientInfo": {
                "name": "cdeck",
                "title": "cdeck",
                "version": env!("CARGO_PKG_VERSION"),
            },
        });
        let result = self.call("initialize", params).await?;
        let version = result.get("protocolVersion").and_then(Value::as_u64);
        if version != Some(PROTOCOL_VERSION) {
            return Err(AcpError::Protocol(format!(
                "the agent speaks protocol {version:?}, not {PROTOCOL_VERSION}"
            )));
        }
        let auth_methods: Vec<(String, String)> = result
            .get("authMethods")
            .and_then(Value::as_array)
            .map_or(&[][..], Vec::as_slice)
            .iter()
            .filter_map(|method| {
                Some((
                    method.get("id").and_then(Value::as_str)?.to_owned(),
                    method
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                ))
            })
            .collect();
        self.auth_methods = auth_methods.iter().map(|(id, _)| id.clone()).collect();
        let flag = |key: &str| {
            result
                .pointer(key)
                .and_then(Value::as_bool)
                .unwrap_or(false)
        };
        let text = |key: &str| {
            result
                .pointer(key)
                .and_then(Value::as_str)
                .map(str::to_owned)
        };
        let mut skills = Skills::default();
        for (of, skill) in [
            ("/agentCapabilities/loadSession", Skills::LOAD),
            (
                "/agentCapabilities/promptCapabilities/image",
                Skills::IMAGES,
            ),
            ("/agentCapabilities/mcpCapabilities/http", Skills::HTTP_MCP),
            (
                "/agentCapabilities/sessionCapabilities/systemPrompt",
                Skills::SYSTEM_PROMPT,
            ),
        ] {
            if flag(of) {
                skills = skills.union(skill);
            }
        }
        Ok(AgentInfo {
            name: text("/agentInfo/name").unwrap_or_default(),
            version: text("/agentInfo/version"),
            skills,
            auth_methods,
        })
    }

    /// `session/new`, with the project's servers and, where the agent takes one, a system text.
    ///
    /// # Errors
    ///
    /// [`AcpError::SignInNeeded`] when the agent has no login; others as for any call.
    pub async fn new_session(
        &mut self,
        cwd: &Path,
        servers: &[Value],
        system: Option<&str>,
    ) -> Result<SessionOpened, AcpError> {
        let params = opening(cwd, servers, system);
        self.opened("session/new", params.into(), None).await
    }

    /// `session/load`: go on with a session the agent kept. What it replays of the history
    /// comes as notes, passed over.
    ///
    /// # Errors
    ///
    /// [`AcpError::NotFound`] when it no longer has this one.
    pub async fn load_session(
        &mut self,
        id: &str,
        cwd: &Path,
        servers: &[Value],
        system: Option<&str>,
    ) -> Result<SessionOpened, AcpError> {
        let mut params = opening(cwd, servers, system);
        params.insert("sessionId".to_owned(), json!(id));
        let opened = self.opened("session/load", params.into(), Some(id)).await;
        // What it replayed of the history is in the log already.
        self.held.retain(|heard| !matches!(heard, Heard::Note(_)));
        opened
    }

    /// `known` is the session asked for, where the answer need not name it.
    async fn opened(
        &mut self,
        method: &str,
        params: Value,
        known: Option<&str>,
    ) -> Result<SessionOpened, AcpError> {
        let result = self.call(method, params).await?;
        let id = result
            .get("sessionId")
            .and_then(Value::as_str)
            .or(known)
            .ok_or_else(|| AcpError::Protocol(format!("{method} returned no sessionId")))?
            .to_owned();
        Ok(SessionOpened {
            id,
            info: session_info(&result),
        })
    }

    /// `session/set_model`.
    ///
    /// # Errors
    ///
    /// The agent refused the model.
    pub async fn set_model(&mut self, session: &str, model: &str) -> Result<(), AcpError> {
        let params = json!({ "sessionId": session, "modelId": model });
        self.call("session/set_model", params).await.map(|_| ())
    }

    /// `session/set_config_option`.
    ///
    /// # Errors
    ///
    /// The agent refused the value.
    pub async fn set_option(
        &mut self,
        session: &str,
        id: &str,
        value: &Value,
    ) -> Result<(), AcpError> {
        let params = json!({ "sessionId": session, "configId": id, "value": value });
        self.call("session/set_config_option", params)
            .await
            .map(|_| ())
    }

    /// `session/prompt`: a whole turn. Its answer comes when the turn ends; what the turn says
    /// comes through [`Client::heard`] meanwhile.
    ///
    /// # Errors
    ///
    /// The agent is gone.
    pub fn prompt(&self, session: &str, blocks: &[Value]) -> Result<Request, AcpError> {
        let params = json!({ "sessionId": session, "prompt": blocks });
        self.send("session/prompt", &params)
    }

    /// Send a request; its answer is waited for by whoever holds it.
    ///
    /// # Errors
    ///
    /// The agent is gone.
    pub fn send(&self, method: &str, params: &Value) -> Result<Request, AcpError> {
        let (tx, rx) = oneshot::channel();
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        self.waiting
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id, tx);
        if let Err(error) = self.write(&json!({
            "jsonrpc": "2.0", "id": id, "method": method, "params": params,
        })) {
            self.waiting
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(&id);
            return Err(error);
        }
        Ok(Request {
            method: method.to_owned(),
            reply: rx,
        })
    }

    /// Send a request and wait for its answer, up to [`SHORT`]. What the agent says meanwhile
    /// is kept for [`Client::heard`].
    ///
    /// # Errors
    ///
    /// The agent is gone, silent, or answered with an error.
    pub async fn call(&mut self, method: &str, params: Value) -> Result<Value, AcpError> {
        let mut request = self.send(method, &params)?;
        let answer = request.answered(self.short);
        tokio::pin!(answer);
        loop {
            tokio::select! {
                biased;
                answer = &mut answer => return answer,
                heard = self.read() => match heard {
                    Some(Heard::Gone(error)) => {
                        self.held.push_back(Heard::Gone(error.clone()));
                        return Err(error);
                    }
                    Some(heard) => self.held.push_back(heard),
                    None => return Err(AcpError::Died(self.last_words())),
                },
            }
        }
    }

    /// The answer to the agent's own request `id`.
    ///
    /// # Errors
    ///
    /// The agent is gone.
    pub fn reply(&self, id: &Value, result: &Value) -> Result<(), AcpError> {
        self.write(&json!({ "jsonrpc": "2.0", "id": id, "result": result }))
    }

    /// A refusal to the agent's own request `id`.
    ///
    /// # Errors
    ///
    /// The agent is gone.
    pub fn refuse(&self, id: &Value, code: i64, message: &str) -> Result<(), AcpError> {
        self.write(&json!({
            "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message },
        }))
    }

    /// `session/cancel`, a notification.
    ///
    /// # Errors
    ///
    /// The agent is gone.
    pub fn cancel(&self, session: &str) -> Result<(), AcpError> {
        self.write(&json!({
            "jsonrpc": "2.0", "method": "session/cancel", "params": { "sessionId": session },
        }))
    }

    fn write(&self, message: &Value) -> Result<(), AcpError> {
        if self.transport.outgoing.send(message.to_string()).is_ok() {
            Ok(())
        } else {
            Err(AcpError::Died(self.last_words()))
        }
    }

    /// The next thing the agent said that is not an answer; `None` once the stream has ended
    /// and its [`Heard::Gone`] was given. Safe to drop while it waits.
    pub async fn heard(&mut self) -> Option<Heard> {
        match self.held.pop_front() {
            Some(heard) => Some(heard),
            None => self.read().await,
        }
    }

    /// The next line that is for the listener; answers go to their waiters on the way.
    async fn read(&mut self) -> Option<Heard> {
        if self.ended {
            return None;
        }
        loop {
            let Some(line) = self.transport.incoming.recv().await.flatten() else {
                return Some(self.over(AcpError::Died(self.last_words())));
            };
            self.last_heard = Instant::now();
            if let Some(heard) = self.routed(&line) {
                return Some(heard);
            }
        }
    }

    /// The stream is at its end: nobody who waits for an answer will get one.
    fn over(&mut self, why: AcpError) -> Heard {
        self.ended = true;
        self.waiting
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
        Heard::Gone(why)
    }

    /// A line of the agent's: an answer goes to whoever waits for it; anything else is for
    /// the one who listens.
    fn routed(&mut self, line: &str) -> Option<Heard> {
        if line.trim().is_empty() {
            return None;
        }
        let Some(mut message) = serde_json::from_str::<Value>(line)
            .ok()
            .filter(Value::is_object)
        else {
            self.malformed_run += 1;
            tracing::warn!(
                line = %line.chars().take(120).collect::<String>(),
                "a line from the agent is not JSON-RPC"
            );
            return (self.malformed_run > MAX_MALFORMED_RUN).then(|| {
                self.over(AcpError::Protocol(
                    "the agent's output is not JSON-RPC".to_owned(),
                ))
            });
        };
        self.malformed_run = 0;
        let method = message
            .get("method")
            .and_then(Value::as_str)
            .map(str::to_owned);
        match (method, message.get("id").cloned()) {
            (Some(method), Some(id)) => Some(Heard::Ask {
                id,
                method,
                params: message
                    .get_mut("params")
                    .map(Value::take)
                    .unwrap_or_default(),
            }),
            (Some(_), None) => Some(Heard::Note(message)),
            (None, Some(id)) => {
                let answer = match message.get("error") {
                    Some(error) => Err(AcpError::of(
                        error.get("code").and_then(Value::as_i64).unwrap_or(0),
                        error
                            .get("message")
                            .and_then(Value::as_str)
                            .unwrap_or_default(),
                        &self.auth_methods,
                    )),
                    None => Ok(message
                        .get_mut("result")
                        .map(Value::take)
                        .unwrap_or_default()),
                };
                let waiter = self
                    .waiting
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .remove(&id.as_u64().unwrap_or(u64::MAX));
                if let Some(waiter) = waiter {
                    // Whoever asked no longer waits: the answer is nothing to anyone.
                    let _ = waiter.send(answer);
                }
                None
            }
            (None, None) => None,
        }
    }

    /// Whether the stream is still open.
    #[cfg(test)]
    pub fn is_open(&self) -> bool {
        !self.ended
    }

    /// The last of what the agent said on its errors.
    #[must_use]
    pub fn last_words(&self) -> String {
        self.transport.last_words()
    }

    /// How long a call waits, where a test cannot wait two minutes.
    #[cfg(test)]
    pub fn hurry(&mut self, limit: Duration) {
        self.short = limit;
    }

    /// Count now as the last time the agent was heard: it was busy with something of ours.
    pub fn touch(&mut self) {
        self.last_heard = Instant::now();
    }

    /// When the last line came from the agent.
    #[must_use]
    pub const fn last_heard(&self) -> Instant {
        self.last_heard
    }
}

/// What opening a session gave: its id at the agent, and what the session offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionOpened {
    pub id: String,
    pub info: SessionInfo,
}

/// What a session is opened or loaded with.
fn opening(cwd: &Path, servers: &[Value], system: Option<&str>) -> Map<String, Value> {
    let mut params = Map::new();
    params.insert("cwd".to_owned(), json!(cwd.to_string_lossy()));
    params.insert("mcpServers".to_owned(), json!(servers));
    if let Some(text) = system {
        params.insert("systemPrompt".to_owned(), system_prompt(text));
    }
    params
}

fn system_prompt(text: &str) -> Value {
    json!({ "mode": "append", "content": [{ "type": "text", "text": text }] })
}

/// The models and options a `session/new` or `session/load` result lists: the `models` form,
/// and `configOptions` (its selects, flat or in groups). An option of another kind is passed
/// over: the agent keeps its value.
#[must_use]
pub fn session_info(result: &Value) -> SessionInfo {
    let mut info = SessionInfo::default();
    for model in result
        .pointer("/models/availableModels")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice)
    {
        if let Some(id) = model.get("modelId").and_then(Value::as_str) {
            info.models.push(AcpModel {
                id: id.to_owned(),
                name: model.get("name").and_then(Value::as_str).map(str::to_owned),
            });
        }
    }
    info.current_model = result
        .pointer("/models/currentModelId")
        .and_then(Value::as_str)
        .map(str::to_owned);
    for option in result
        .get("configOptions")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice)
    {
        if option.get("type").and_then(Value::as_str) != Some("select") {
            continue;
        }
        let mut choices = Vec::new();
        for entry in option
            .get("options")
            .and_then(Value::as_array)
            .map_or(&[][..], Vec::as_slice)
        {
            collect_choices(entry, &mut choices);
        }
        info.options.push(ConfigOption {
            id: option
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            name: option
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            category: option
                .get("category")
                .and_then(Value::as_str)
                .map(str::to_owned),
            value: option
                .get("currentValue")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            choices,
        });
    }
    info
}

/// The values of one option entry, which may be a group of them.
fn collect_choices(entry: &Value, into: &mut Vec<(String, String)>) {
    if let Some(group) = entry.get("options").and_then(Value::as_array) {
        for one in group {
            collect_choices(one, into);
        }
        return;
    }
    let Some(value) = entry.get("value").and_then(Value::as_str) else {
        return;
    };
    let label = entry.get("name").and_then(Value::as_str).unwrap_or(value);
    into.push((value.to_owned(), label.to_owned()));
}

/// The project's servers as ACP `mcpServers` entries. An HTTP server is passed only where the
/// agent takes them; those left out are named by the second of the pair.
#[must_use]
pub fn mcp_servers(servers: &[Server], http: bool) -> (Vec<Value>, Vec<String>) {
    let pairs = |all: &std::collections::BTreeMap<String, String>| {
        all.iter()
            .map(|(name, value)| json!({ "name": name, "value": value }))
            .collect::<Vec<_>>()
    };
    let mut out = Vec::new();
    let mut left = Vec::new();
    for server in servers {
        match &server.how {
            How::Program { command, args, env } => out.push(json!({
                "name": server.name,
                "command": command,
                "args": args,
                "env": pairs(env),
            })),
            How::Http { url, headers } if http => out.push(json!({
                "type": "http", "name": server.name, "url": url, "headers": pairs(headers),
            })),
            How::Http { .. } => left.push(server.name.clone()),
        }
    }
    (out, left)
}

#[cfg(test)]
#[path = "client_tests.rs"]
mod tests;
