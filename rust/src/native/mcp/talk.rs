//! Speaking with a server: requests with their answers, over whichever wire, in the way that it
//! knows, and what it asks meanwhile.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};

use super::a2a::Remote;
use super::card::RESOURCE;
use super::inbox::{Inbox, Said};
use super::pipes::Pipes;
use super::server::{How, SESSION, Server, Speaks};
use super::web::{Headers, Web, plain};
use super::{CALL, Host, LEGACY, MODERN, McpError, Person, locked};
use crate::native::cancel::Cancel;

/// Which way of speaking a server knows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Era {
    Modern,
    Legacy,
}

pub enum Wire {
    Pipes(Pipes),
    Web(Arc<Web>),
    /// An agent elsewhere, which speaks no MCP itself.
    Agent(Box<Remote>),
}

pub struct Talk {
    pub wire: Wire,
    pub inbox: Arc<Inbox>,
    pub era: Era,
    next: AtomicU64,
    used: Mutex<Instant>,
}

/// Who waits for an answer.
pub struct Waiting<'a> {
    /// How long.
    pub limit: Duration,
    pub cancel: &'a Cancel,
    /// Whoever answers when the server asks something meanwhile.
    pub person: Option<&'a dyn Person>,
}

impl Talk {
    /// Open the wire to `server`.
    pub async fn open(server: &Server, host: Arc<dyn Host>) -> Result<Self, McpError> {
        let inbox = Arc::new(Inbox::new(host.folder()));
        let wire = match &server.how {
            How::Program { command, args, env } => {
                let mut program = host.command(command, args).await;
                let filled = |text: &String| text.replace(SESSION, host.session());
                program.envs(env.iter().map(|(name, text)| (name, filled(text))));
                Wire::Pipes(Pipes::open(program, Arc::clone(&inbox))?)
            }
            How::Http(http) if http.speaks == Speaks::Agent => {
                let limit = server.limit.unwrap_or(CALL);
                let remote = Remote::new(&server.name, http, limit, host, Arc::clone(&inbox));
                Wire::Agent(Box::new(remote))
            }
            How::Http(http) => {
                let web = Web::new(&server.name, http, Some(MODERN), host, Arc::clone(&inbox))?;
                Wire::Web(Arc::new(web))
            }
        };
        Ok(Self {
            wire,
            inbox,
            era: Era::Modern,
            next: AtomicU64::new(1),
            used: Mutex::new(Instant::now()),
        })
    }

    /// The wire, where it is one to an address.
    pub const fn web(&self) -> Option<&Arc<Web>> {
        match &self.wire {
            Wire::Web(web) => Some(web),
            Wire::Pipes(_) | Wire::Agent(_) => None,
        }
    }

    /// How long nobody has asked it anything.
    pub fn idle(&self) -> Duration {
        locked(&self.used).elapsed()
    }

    /// A request, and the number that its answer has.
    pub fn message(&self, method: &str, mut params: Value) -> (u64, Value) {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        if self.era == Era::Modern
            && let Some(params) = params.as_object_mut()
        {
            params.insert("_meta".to_owned(), meta());
        }
        let message = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        (id, message)
    }

    pub async fn say(&self, message: &Value) {
        match &self.wire {
            Wire::Pipes(pipes) => pipes.say(message),
            Wire::Web(web) => web.say(message).await,
            // It hears what it asked for with the next request.
            Wire::Agent(_) => {}
        }
    }

    pub async fn ask(&self, method: &str, params: Value, limit: Duration) -> Said {
        let waiting = Waiting {
            limit,
            cancel: &Cancel::default(),
            person: None,
        };
        self.send(method, params, None, &waiting).await
    }

    /// Send a request and wait for its answer. What the server asks the person meanwhile is passed
    /// on, and the time that they take is not the server's. `input` is the schema of the tool that
    /// is called.
    pub async fn send(
        &self,
        method: &str,
        params: Value,
        input: Option<&Value>,
        waiting: &Waiting<'_>,
    ) -> Said {
        *locked(&self.used) = Instant::now();
        let (id, message) = self.message(method, params);
        let headers = self.headers(&message, input);
        let asked = async {
            match &self.wire {
                Wire::Pipes(pipes) => pipes.ask(id, &message).await,
                Wire::Web(web) => web.ask(id, &message, &headers).await,
                Wire::Agent(agent) => agent.ask(&message).await,
            }
        };
        tokio::pin!(asked);
        let said = loop {
            let question = tokio::select! {
                said = &mut asked => break said,
                () = tokio::time::sleep(waiting.limit) => {
                    break Err(McpError::Silent(waiting.limit.as_secs()));
                }
                () = waiting.cancel.cancelled() => break Err(McpError::Stopped),
                question = self.inbox.question(), if waiting.person.is_some() => question,
            };
            if let Some(person) = waiting.person {
                self.reply(&question, person).await;
            }
        };
        *locked(&self.used) = Instant::now();
        said
    }

    /// Answer a question of the server.
    async fn reply(&self, question: &Value, person: &dyn Person) {
        let result = self.answered(question, person).await;
        let id = question.get("id").cloned().unwrap_or_default();
        self.say(&json!({ "jsonrpc": "2.0", "id": id, "result": result }))
            .await;
    }

    /// The answer to something that the server asks while it works.
    pub async fn answered(&self, request: &Value, person: &dyn Person) -> Value {
        let params = request.get("params").unwrap_or(&Value::Null);
        match request.get("method").and_then(Value::as_str) {
            Some("elicitation/create") => person.answer(params).await,
            Some("roots/list") => self.inbox.root(),
            _ => Value::Null,
        }
    }

    /// The parts of a request that the modern way repeats in headers, for whatever stands between.
    pub fn headers(&self, message: &Value, input: Option<&Value>) -> Headers {
        let mut out = Headers::new();
        if self.era == Era::Legacy {
            return out;
        }
        let text = |pointer: &str| message.pointer(pointer).and_then(Value::as_str);
        let method = text("/method").unwrap_or_default();
        out.insert("mcp-method".to_owned(), method.to_owned());
        let name = match method {
            "tools/call" | "prompts/get" => text("/params/name"),
            RESOURCE => text("/params/uri"),
            _ => None,
        };
        out.extend(name.map(|name| ("mcp-name".to_owned(), plain(name))));
        let fields = input.and_then(|input| input.get("properties")?.as_object());
        if let (Some(fields), Some(given)) = (fields, message.pointer("/params/arguments")) {
            out.extend(repeated(fields, given));
        }
        out
    }
}

/// The arguments that a tool wants to see in headers.
fn repeated(fields: &Map<String, Value>, given: &Value) -> Headers {
    let one = |(key, field): (&String, &Value)| {
        let header = field.get("x-mcp-header")?.as_str()?.to_ascii_lowercase();
        let value = match given.get(key)? {
            Value::String(text) => text.clone(),
            value @ (Value::Number(_) | Value::Bool(_)) => value.to_string(),
            _ => return None,
        };
        Some((format!("mcp-param-{header}"), plain(&value)))
    };
    fields.iter().filter_map(one).collect()
}

fn capabilities() -> Value {
    json!({ "elicitation": { "form": {}, "url": {} }, "roots": {} })
}

/// What is said first to a server that wants to be greeted.
pub fn hello() -> Value {
    json!({
        "protocolVersion": LEGACY,
        "capabilities": capabilities(),
        "clientInfo": { "name": "cdeck", "version": env!("CARGO_PKG_VERSION") },
    })
}

fn meta() -> Value {
    json!({
        "io.modelcontextprotocol/protocolVersion": MODERN,
        "io.modelcontextprotocol/clientInfo": { "name": "cdeck", "version": env!("CARGO_PKG_VERSION") },
        "io.modelcontextprotocol/clientCapabilities": capabilities(),
    })
}
