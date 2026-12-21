//! A fake ACP agent for tests: it speaks protocol version 1 over in-memory channels, in the
//! shapes the specification gives, with one scripted [`Behaviour`] for `session/prompt`.
//! Everything the client sent is kept in [`Fake::seen`], and the answers the client gave to
//! the agent's own requests in [`Fake::answers`], so a test can assert on both directions.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use super::acp::Transport;

/// What the fake does when it is prompted.
#[derive(Debug, Clone)]
pub enum Behaviour {
    /// A garbage line, two text chunks, a tool call that completes, end of turn.
    Stream,
    /// Request permission for one tool call of each kind (each announced by a `tool_call`
    /// update carrying the kind, the request naming only the id), then end the turn.
    Ask(Vec<&'static str>),
    /// One chunk of the given text, then end of turn.
    Text(String),
    /// Ask to read each path with `fs/read_text_file`.
    ReadFiles(Vec<String>),
    /// Send one chunk and then vanish (the pipe closes).
    DieMidTurn,
    /// Never answer the prompt.
    Silent,
    /// Answer the prompt after a delay, with nothing in between.
    Slow(Duration),
    /// Send a chunk, wait for `session/cancel`, then end the turn as cancelled.
    UntilCancelled,
    /// Never answer the cancel either.
    IgnoreCancel,
}

#[derive(Debug, Clone)]
pub struct Script {
    pub behaviour: Behaviour,
    pub load_session: bool,
    /// `session/new` fails with -32000 (authentication required).
    pub needs_sign_in: bool,
    /// Never answers `initialize`.
    pub mute: bool,
    /// The protocol version `initialize` answers with.
    pub version: u64,
}

impl Script {
    pub fn new(behaviour: Behaviour) -> Self {
        Self {
            behaviour,
            load_session: true,
            needs_sign_in: false,
            mute: false,
            version: 1,
        }
    }
}

pub struct Fake {
    pub seen: Arc<Mutex<Vec<Value>>>,
    pub answers: Arc<Mutex<Vec<Value>>>,
}

impl Fake {
    pub fn methods(&self) -> Vec<String> {
        self.seen
            .lock()
            .map(|seen| {
                seen.iter()
                    .filter_map(|m| m.get("method").and_then(Value::as_str).map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn request(&self, method: &str) -> Option<Value> {
        self.seen.lock().ok().and_then(|seen| {
            seen.iter()
                .find(|m| m.get("method").and_then(Value::as_str) == Some(method))
                .cloned()
        })
    }

    pub fn answers(&self) -> Vec<Value> {
        self.answers.lock().map(|a| a.clone()).unwrap_or_default()
    }
}

/// The client's side of a fake agent running the script.
pub fn spawn(script: Script) -> (Transport, Fake) {
    let (to_agent, from_client) = unbounded_channel::<String>();
    let (to_client, from_agent) = unbounded_channel::<Option<String>>();
    let fake = Fake {
        seen: Arc::default(),
        answers: Arc::default(),
    };
    let agent = Agent {
        script,
        rx: from_client,
        tx: to_client,
        seen: Arc::clone(&fake.seen),
        answers: Arc::clone(&fake.answers),
        next: 1000,
    };
    tokio::spawn(agent.run());
    (Transport::from_channels(from_agent, to_agent), fake)
}

struct Agent {
    script: Script,
    rx: UnboundedReceiver<String>,
    tx: UnboundedSender<Option<String>>,
    seen: Arc<Mutex<Vec<Value>>>,
    answers: Arc<Mutex<Vec<Value>>>,
    next: u64,
}

impl Agent {
    fn send(&self, message: &Value) {
        let _ = self.tx.send(Some(message.to_string()));
    }

    fn reply(&self, id: &Value, result: Value) {
        let mut message = json!({ "jsonrpc": "2.0", "id": id });
        message["result"] = result;
        self.send(&message);
    }

    fn fail(&self, id: &Value, code: i64, message: &str) {
        self.send(&json!({
            "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message },
        }));
    }

    fn update(&self, session: &str, update: &Value) {
        self.send(&json!({
            "jsonrpc": "2.0", "method": "session/update",
            "params": { "sessionId": session, "update": update },
        }));
    }

    fn chunk(&self, session: &str, text: &str) {
        self.update(
            session,
            &json!({
                "sessionUpdate": "agent_message_chunk",
                "content": { "type": "text", "text": text },
            }),
        );
    }

    /// The next message from the client, recorded.
    async fn next_message(&mut self) -> Option<Value> {
        loop {
            let line = self.rx.recv().await?;
            if let Ok(message) = serde_json::from_str::<Value>(&line) {
                if let Ok(mut seen) = self.seen.lock() {
                    seen.push(message.clone());
                }
                return Some(message);
            }
        }
    }

    /// Send a request to the client and wait for its answer.
    async fn ask(&mut self, method: &str, params: Value) -> Option<Value> {
        self.next += 1;
        let id = self.next;
        self.send(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        loop {
            let message = self.next_message().await?;
            if message.get("id").and_then(Value::as_u64) == Some(id)
                && message.get("method").is_none()
            {
                if let Ok(mut answers) = self.answers.lock() {
                    answers.push(message.clone());
                }
                return Some(message);
            }
        }
    }

    async fn run(mut self) {
        while let Some(message) = self.next_message().await {
            let id = message.get("id").cloned().unwrap_or(Value::Null);
            let params = message.get("params").cloned().unwrap_or(Value::Null);
            match message.get("method").and_then(Value::as_str) {
                Some("initialize") => {
                    if self.script.mute {
                        continue;
                    }
                    self.reply(
                        &id,
                        json!({
                            "protocolVersion": self.script.version,
                            "agentCapabilities": { "loadSession": self.script.load_session },
                            "agentInfo": { "name": "fake-agent", "version": "0.0.0" },
                            "authMethods": [{ "id": "terminal-login", "name": "Terminal login" }],
                        }),
                    );
                }
                Some("session/new") => {
                    if self.script.needs_sign_in {
                        self.fail(&id, -32000, "Authentication required");
                    } else {
                        self.reply(
                            &id,
                            json!({
                                "sessionId": "sess_fake_1",
                                "models": {
                                    "currentModelId": "gemini-4-neon",
                                    "availableModels": [
                                        { "modelId": "gemini-4-neon", "name": "Neon" },
                                        { "modelId": "gemini-4-hydrogen", "name": "Hydrogen" },
                                    ],
                                },
                            }),
                        );
                    }
                }
                Some("session/load") => {
                    if params.get("sessionId").and_then(Value::as_str) == Some("sess_fake_1") {
                        // History is replayed before the answer, as the specification says.
                        let old = json!({
                            "sessionUpdate": "agent_message_chunk",
                            "content": { "type": "text", "text": "OLD HISTORY" },
                        });
                        self.update("sess_fake_1", &old);
                        self.reply(&id, json!({}));
                    } else {
                        self.fail(&id, -32002, "Session not found: nope");
                    }
                }
                Some("session/set_model") => self.reply(&id, json!({})),
                Some("session/prompt") => {
                    let session = params
                        .get("sessionId")
                        .and_then(Value::as_str)
                        .unwrap_or("sess_fake_1")
                        .to_owned();
                    if !self.prompt(&id, &session).await {
                        return;
                    }
                }
                _ => {}
            }
        }
    }

    /// Run the scripted turn; `false`: the agent is gone.
    async fn prompt(&mut self, id: &Value, session: &str) -> bool {
        match self.script.behaviour.clone() {
            Behaviour::Stream => {
                let _ = self.tx.send(Some("this is not json".to_owned()));
                self.chunk(session, "Found ");
                self.update(
                    session,
                    &json!({
                        "sessionUpdate": "tool_call", "toolCallId": "call_1",
                        "title": "Reading main.rs", "kind": "read", "status": "pending",
                    }),
                );
                self.update(
                    session,
                    &json!({
                        "sessionUpdate": "tool_call_update", "toolCallId": "call_1",
                        "status": "completed",
                    }),
                );
                self.chunk(session, "three files.");
                self.reply(id, json!({ "stopReason": "end_turn" }));
            }
            Behaviour::Text(text) => {
                self.chunk(session, &text);
                self.reply(id, json!({ "stopReason": "end_turn" }));
            }
            Behaviour::Ask(kinds) => {
                for (n, kind) in kinds.iter().enumerate() {
                    let call = format!("call_{n}");
                    self.update(
                        session,
                        &json!({
                            "sessionUpdate": "tool_call", "toolCallId": call,
                            "title": format!("{kind} tool"), "kind": kind, "status": "pending",
                        }),
                    );
                    self.ask(
                        "session/request_permission",
                        json!({
                            "sessionId": session,
                            "toolCall": { "toolCallId": call },
                            "options": [
                                { "optionId": "always", "name": "Always", "kind": "allow_always" },
                                { "optionId": "allow-once", "name": "Allow", "kind": "allow_once" },
                                { "optionId": "reject-once", "name": "Reject", "kind": "reject_once" },
                            ],
                        }),
                    )
                    .await;
                }
                self.chunk(session, "asked");
                self.reply(id, json!({ "stopReason": "end_turn" }));
            }
            Behaviour::ReadFiles(paths) => {
                for path in paths {
                    self.ask(
                        "fs/read_text_file",
                        json!({ "sessionId": session, "path": path }),
                    )
                    .await;
                }
                self.reply(id, json!({ "stopReason": "end_turn" }));
            }
            Behaviour::DieMidTurn => {
                self.chunk(session, "partial");
                let _ = self.tx.send(None);
                return false;
            }
            Behaviour::Silent => {}
            Behaviour::Slow(delay) => {
                tokio::time::sleep(delay).await;
                self.reply(id, json!({ "stopReason": "end_turn" }));
            }
            Behaviour::UntilCancelled => {
                self.chunk(session, "working");
                while let Some(message) = self.next_message().await {
                    if message.get("method").and_then(Value::as_str) == Some("session/cancel") {
                        self.reply(id, json!({ "stopReason": "cancelled" }));
                        break;
                    }
                }
            }
            Behaviour::IgnoreCancel => {
                self.chunk(session, "working");
            }
        }
        true
    }
}
