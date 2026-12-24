//! MCP servers, as their client: over a program's pipes or over HTTP. Speaks the version without
//! a handshake (2026-07-28), and with servers that do not know it the one before (2025-11-25).

use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead as _, BufReader, Write as _};
use std::process::{ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::cancel::Cancel;

const MODERN: &str = "2026-07-28";
const LEGACY: &str = "2025-11-25";
/// How long a server may think about the first question before it is taken for an old one.
const PROBE: Duration = Duration::from_secs(10);
/// How long it may take to start: some are installed on their first run.
const START: Duration = Duration::from_secs(60);
/// One call.
const CALL: Duration = Duration::from_secs(600);
/// Errors that only a server of the modern kind gives: an unsupported version, headers that do
/// not match the body, a missing capability.
const MODERN_ERRORS: [i64; 3] = [-32022, -32020, -32021];
/// The largest answer that is read.
const ANSWER_MAX: usize = 32 * 1024 * 1024;

/// A server, as a settings file names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Server {
    pub name: String,
    pub how: How,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum How {
    Program {
        command: String,
        args: Vec<String>,
        env: BTreeMap<String, String>,
    },
    Http {
        url: String,
        headers: BTreeMap<String, String>,
    },
}

impl Server {
    /// An entry of `mcpServers`, with `${VAR}` and `${VAR:-default}` filled in.
    #[must_use]
    pub fn of(name: &str, entry: &Value, var: &dyn Fn(&str) -> Option<String>) -> Option<Self> {
        let text = |key: &str| Some(filled(entry.get(key)?.as_str()?, var));
        let table = |key: &str| {
            let all = entry.get(key).and_then(Value::as_object);
            all.into_iter()
                .flatten()
                .filter_map(|(k, v)| Some((k.clone(), filled(v.as_str()?, var))))
                .collect()
        };
        let how = if let Some(url) = text("url") {
            How::Http {
                url,
                headers: table("headers"),
            }
        } else {
            let args = entry.get("args").and_then(Value::as_array);
            How::Program {
                command: text("command")?,
                args: args
                    .into_iter()
                    .flatten()
                    .filter_map(|a| Some(filled(a.as_str()?, var)))
                    .collect(),
                env: table("env"),
            }
        };
        Some(Self {
            name: name.to_owned(),
            how,
        })
    }

    /// A name for exactly this configuration, that says nothing of what is in it.
    #[must_use]
    pub fn mark(&self) -> String {
        use sha2::{Digest as _, Sha256};
        let digest = Sha256::digest(format!("{self:?}").as_bytes());
        crate::model::paths::hex(digest.get(..12).unwrap_or_default())
    }
}

fn filled(text: &str, var: &dyn Fn(&str) -> Option<String>) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some((before, after)) = rest.split_once("${") {
        out.push_str(before);
        let Some((name, after)) = after.split_once('}') else {
            out.push_str("${");
            rest = after;
            continue;
        };
        let (name, default) = match name.split_once(":-") {
            Some((name, default)) => (name, Some(default)),
            None => (name, None),
        };
        out.push_str(&var(name).or(default.map(str::to_owned)).unwrap_or_default());
        rest = after;
    }
    out.push_str(rest);
    out
}

/// A tool that a server offers.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Offer {
    pub name: String,
    #[serde(default)]
    pub about: String,
    #[serde(default)]
    pub input: Value,
}

/// What a server says about itself.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Card {
    pub tools: Vec<Offer>,
    /// How to use it, in its own words.
    #[serde(default)]
    pub instructions: String,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum McpError {
    #[error("it needs a sign-in")]
    SignIn,
    #[error("it does not run: {0}")]
    Gone(String),
    #[error("it did not answer in {0} s")]
    Silent(u64),
    #[error("stopped")]
    Stopped,
    #[error("{message}")]
    Said { code: i64, message: String },
}

/// Which way of speaking a server knows.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Era {
    Modern,
    /// With the version agreed on, and over HTTP the session it gave.
    Legacy {
        version: String,
        session: Option<String>,
    },
}

/// A server that runs.
pub struct Client {
    wire: Wire,
    era: Era,
    next: AtomicU64,
    used: Mutex<Instant>,
    pub card: Card,
}

enum Wire {
    Pipes(Pipes),
    Http {
        client: reqwest::Client,
        runtime: tokio::runtime::Handle,
        url: String,
        headers: BTreeMap<String, String>,
    },
}

struct Answer {
    value: Result<Value, McpError>,
    session: Option<String>,
    /// The HTTP status, when it was an error.
    status: Option<u16>,
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Client {
    /// Start `server` and learn what it offers. `keep` makes the command that runs a program
    /// which ends with this process. Blocking.
    pub fn start(
        server: &Server,
        runtime: &tokio::runtime::Handle,
        keep: &dyn Fn(&str, &[String]) -> Command,
    ) -> Result<Self, McpError> {
        let wire = match &server.how {
            How::Program { command, args, env } => {
                Wire::Pipes(Pipes::open(keep(command, args).envs(env))?)
            }
            How::Http { url, headers } => Wire::Http {
                client: reqwest::Client::builder()
                    .user_agent(concat!("cdeck/", env!("CARGO_PKG_VERSION")))
                    .connect_timeout(Duration::from_secs(15))
                    .build()
                    .map_err(|e| McpError::Gone(e.to_string()))?,
                runtime: runtime.clone(),
                url: url.clone(),
                headers: headers.clone(),
            },
        };
        let mut client = Self {
            wire,
            era: Era::Modern,
            next: AtomicU64::new(1),
            used: Mutex::new(Instant::now()),
            card: Card::default(),
        };
        let about = client.greet()?;
        let words = about.get("instructions").and_then(Value::as_str);
        words
            .unwrap_or_default()
            .clone_into(&mut client.card.instructions);
        client.card.tools = client.offers()?;
        Ok(client)
    }

    /// Find out which way it speaks; what it says about itself.
    fn greet(&mut self) -> Result<Value, McpError> {
        let probe = self.send("server/discover", json!({}), PROBE, &Cancel::default());
        match probe.value {
            Ok(about) => return Ok(about),
            // A modern one that knows no `discover` says so in a modern way.
            Err(McpError::Said { code, .. }) if MODERN_ERRORS.contains(&code) => {
                return Ok(Value::Null);
            }
            Err(error @ (McpError::Gone(_) | McpError::SignIn)) if probe.status.is_none() => {
                return Err(error);
            }
            Err(McpError::SignIn) => return Err(McpError::SignIn),
            Err(_) => {}
        }
        let hello = json!({
            "protocolVersion": LEGACY,
            "capabilities": {},
            "clientInfo": { "name": "cdeck", "version": env!("CARGO_PKG_VERSION") },
        });
        self.era = Era::Legacy {
            version: LEGACY.to_owned(),
            session: None,
        };
        let answer = self.send("initialize", hello, START, &Cancel::default());
        let about = answer.value?;
        self.era = Era::Legacy {
            version: about
                .get("protocolVersion")
                .and_then(Value::as_str)
                .unwrap_or(LEGACY)
                .to_owned(),
            session: answer.session,
        };
        self.notify("notifications/initialized");
        Ok(about)
    }

    fn offers(&self) -> Result<Vec<Offer>, McpError> {
        let mut offers = Vec::new();
        let mut cursor = Value::Null;
        // A server that never ends its list is cut off.
        for _ in 0..50 {
            let params = if cursor.is_null() {
                json!({})
            } else {
                json!({ "cursor": cursor })
            };
            let page = self.ask("tools/list", params, START, &Cancel::default())?;
            for tool in page
                .get("tools")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let text = |key: &str| tool.get(key).and_then(Value::as_str);
                let Some(name) = text("name") else { continue };
                offers.push(Offer {
                    name: name.to_owned(),
                    about: text("description").unwrap_or_default().to_owned(),
                    input: tool.get("inputSchema").cloned().unwrap_or_default(),
                });
            }
            cursor = page.get("nextCursor").cloned().unwrap_or_default();
            if cursor.is_null() {
                break;
            }
        }
        Ok(offers)
    }

    /// Call one of its tools; the whole result.
    pub fn call(&self, tool: &str, input: &Value, cancel: &Cancel) -> Result<Value, McpError> {
        let params = json!({ "name": tool, "arguments": input });
        self.ask("tools/call", params, CALL, cancel)
    }

    /// How long nobody has asked it anything.
    #[must_use]
    pub fn idle(&self) -> Duration {
        locked(&self.used).elapsed()
    }

    #[must_use]
    pub fn is_gone(&self) -> bool {
        matches!(&self.wire, Wire::Pipes(pipes) if locked(&pipes.waiting).is_none())
    }

    fn ask(
        &self,
        method: &str,
        params: Value,
        limit: Duration,
        cancel: &Cancel,
    ) -> Result<Value, McpError> {
        self.send(method, params, limit, cancel).value
    }

    fn send(&self, method: &str, mut params: Value, limit: Duration, cancel: &Cancel) -> Answer {
        *locked(&self.used) = Instant::now();
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        if self.era == Era::Modern
            && let Some(params) = params.as_object_mut()
        {
            params.insert("_meta".to_owned(), meta());
        }
        let message = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        let answer = match &self.wire {
            Wire::Pipes(pipes) => Answer {
                value: pipes.ask(id, &message, limit, cancel),
                session: None,
                status: None,
            },
            Wire::Http { runtime, .. } => runtime.block_on(async {
                tokio::select! {
                    answer = self.post(&message, Some(id)) => answer,
                    () = tokio::time::sleep(limit) => failed(McpError::Silent(limit.as_secs())),
                    () = cancel.cancelled() => failed(McpError::Stopped),
                }
            }),
        };
        *locked(&self.used) = Instant::now();
        answer
    }

    fn notify(&self, method: &str) {
        let message = json!({ "jsonrpc": "2.0", "method": method });
        match &self.wire {
            Wire::Pipes(pipes) => pipes.say(&message),
            Wire::Http { runtime, .. } => {
                let _ = runtime.block_on(tokio::time::timeout(PROBE, self.post(&message, None)));
            }
        }
    }

    /// One message over HTTP, and the answer to `id` in what comes back.
    async fn post(&self, message: &Value, id: Option<u64>) -> Answer {
        let Wire::Http {
            client,
            url,
            headers,
            ..
        } = &self.wire
        else {
            return failed(McpError::Gone("it has no address".to_owned()));
        };
        let mut request = client
            .post(url)
            .header("accept", "application/json, text/event-stream")
            .json(message);
        for (name, value) in headers {
            request = request.header(name, value);
        }
        match &self.era {
            Era::Modern => {
                request = request.header("mcp-protocol-version", MODERN);
                for (name, value) in self.said_in_headers(message) {
                    request = request.header(name, plain(&value));
                }
            }
            Era::Legacy { version, session } => {
                request = request.header("mcp-protocol-version", version);
                if let Some(session) = session {
                    request = request.header("mcp-session-id", session);
                }
            }
        }
        let mut response = match request.send().await {
            Ok(response) => response,
            Err(error) => return failed(McpError::Gone(error.without_url().to_string())),
        };
        let status = response.status().as_u16();
        let session = response
            .headers()
            .get("mcp-session-id")
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        if status == 401 || status == 403 {
            return Answer {
                status: Some(status),
                ..failed(McpError::SignIn)
            };
        }
        let mut body = Vec::new();
        loop {
            match response.chunk().await {
                Ok(Some(chunk)) => body.extend_from_slice(&chunk),
                Ok(None) => break,
                Err(error) => return failed(McpError::Gone(error.without_url().to_string())),
            }
            // A stream may stay open after its answer.
            if chunk_ends(&body)
                && let Some(value) = id.and_then(|id| answer_in(&body, id))
            {
                return Answer {
                    value,
                    session,
                    status: None,
                };
            }
            if body.len() > ANSWER_MAX {
                return failed(McpError::Gone("its answer is too large".to_owned()));
            }
        }
        let value = match id {
            None => Ok(Value::Null),
            Some(id) => answer_in(&body, id).unwrap_or_else(|| {
                let said: String = String::from_utf8_lossy(&body).chars().take(200).collect();
                Err(McpError::Said {
                    code: 0,
                    message: format!("it answered {status}: {}", said.trim()),
                })
            }),
        };
        Answer {
            value,
            session,
            status: (status >= 400).then_some(status),
        }
    }

    /// The parts of a request that this version repeats in headers, for whatever stands between.
    fn said_in_headers(&self, message: &Value) -> Vec<(String, String)> {
        let text = |pointer: &str| message.pointer(pointer).and_then(Value::as_str);
        let method = text("/method").unwrap_or_default();
        let mut out = vec![("mcp-method".to_owned(), method.to_owned())];
        let Some(name) = text("/params/name").filter(|_| method == "tools/call") else {
            return out;
        };
        out.push(("mcp-name".to_owned(), name.to_owned()));
        let schema = self.card.tools.iter().find(|t| t.name == name);
        let fields = schema.and_then(|t| t.input.get("properties")?.as_object());
        for (key, field) in fields.into_iter().flatten() {
            let header = field.get("x-mcp-header").and_then(Value::as_str);
            let value = message
                .pointer("/params/arguments")
                .and_then(|a| a.get(key));
            let value = match value {
                Some(Value::String(text)) => text.clone(),
                Some(value @ (Value::Number(_) | Value::Bool(_))) => value.to_string(),
                _ => continue,
            };
            if let Some(header) = header {
                out.push((format!("mcp-param-{header}"), value));
            }
        }
        out
    }
}

fn failed(error: McpError) -> Answer {
    Answer {
        value: Err(error),
        session: None,
        status: None,
    }
}

fn meta() -> Value {
    json!({
        "io.modelcontextprotocol/protocolVersion": MODERN,
        "io.modelcontextprotocol/clientInfo": { "name": "cdeck", "version": env!("CARGO_PKG_VERSION") },
        "io.modelcontextprotocol/clientCapabilities": {},
    })
}

/// A header's value: as it is, or encoded when a header cannot hold it.
fn plain(value: &str) -> String {
    let fits = value.bytes().all(|b| (0x20..0x7f).contains(&b))
        && value.trim() == value
        && !value.starts_with("=?base64?");
    if fits {
        value.to_owned()
    } else {
        let encoded = base64::engine::general_purpose::STANDARD.encode(value);
        format!("=?base64?{encoded}?=")
    }
}

fn chunk_ends(body: &[u8]) -> bool {
    body.ends_with(b"\n\n") || body.ends_with(b"\r\n\r\n")
}

/// The answer to `id` in a body that is one message, a list of them, or a stream of events.
fn answer_in(body: &[u8], id: u64) -> Option<Result<Value, McpError>> {
    if let Ok(whole) = serde_json::from_slice::<Value>(body) {
        return match whole {
            Value::Array(all) => all.iter().find_map(|m| result_of(m, id)),
            one => result_of(&one, id),
        };
    }
    let text = String::from_utf8_lossy(body).replace("\r\n", "\n");
    text.split("\n\n").find_map(|event| {
        let data: Vec<&str> = event
            .lines()
            .filter_map(|l| l.strip_prefix("data:"))
            .map(str::trim_start)
            .collect();
        result_of(&serde_json::from_str(&data.join("\n")).ok()?, id)
    })
}

fn result_of(message: &Value, id: u64) -> Option<Result<Value, McpError>> {
    // An error about a message that could not be read has no id.
    let is_ours = message.get("id").and_then(Value::as_u64) == Some(id)
        || (message.get("id").is_none_or(Value::is_null) && message.get("error").is_some());
    if !is_ours || message.get("method").is_some() {
        return None;
    }
    if let Some(error) = message.get("error") {
        return Some(Err(McpError::Said {
            code: error.get("code").and_then(Value::as_i64).unwrap_or(0),
            message: error
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("it reported an error")
                .to_owned(),
        }));
    }
    Some(Ok(message.get("result").cloned().unwrap_or_default()))
}

type Waiting = HashMap<u64, Sender<Result<Value, McpError>>>;

/// A program spoken to over its pipes, one JSON message a line.
struct Pipes {
    stdin: Arc<Mutex<ChildStdin>>,
    /// Who waits for which answer; `None` once the program is gone.
    waiting: Arc<Mutex<Option<Waiting>>>,
    /// The last it said on its error stream.
    complaint: Arc<Mutex<String>>,
}

impl Pipes {
    fn open(command: &mut Command) -> Result<Self, McpError> {
        let gone = |error: std::io::Error| McpError::Gone(error.to_string());
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(gone)?;
        let (Some(stdin), Some(stdout), Some(stderr)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            return Err(McpError::Gone("it has no pipes".to_owned()));
        };
        let pipes = Self {
            stdin: Arc::new(Mutex::new(stdin)),
            waiting: Arc::new(Mutex::new(Some(HashMap::new()))),
            complaint: Arc::default(),
        };
        let complaint = Arc::clone(&pipes.complaint);
        std::thread::spawn(move || {
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                // The keeper's own word about how it ended says less than the program's.
                if !line.starts_with("exit ") && !line.trim().is_empty() {
                    *locked(&complaint) = line.chars().take(300).collect();
                }
            }
        });
        // Its input closes with the client, which is how it is told to end.
        let (waiting, answers) = (Arc::clone(&pipes.waiting), Arc::downgrade(&pipes.stdin));
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                let Ok(message) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                if message.get("method").is_some() {
                    if let (Some(id), Some(answers)) = (message.get("id"), answers.upgrade()) {
                        put(&answers, &reply_to(id, &message));
                    }
                    continue;
                }
                let id = message.get("id").and_then(Value::as_u64);
                if let Some(id) = id
                    && let Some(result) = result_of(&message, id)
                    && let Some(to) = locked(&waiting).as_mut().and_then(|w| w.remove(&id))
                {
                    let _ = to.send(result);
                }
            }
            // Whoever still waits hears that nobody will answer.
            locked(&waiting).take();
            let _ = child.wait();
        });
        Ok(pipes)
    }

    fn say(&self, message: &Value) {
        put(&self.stdin, message);
    }

    fn ask(
        &self,
        id: u64,
        message: &Value,
        limit: Duration,
        cancel: &Cancel,
    ) -> Result<Value, McpError> {
        let (to, answer) = channel();
        match locked(&self.waiting).as_mut() {
            Some(waiting) => waiting.insert(id, to),
            None => return Err(self.gone()),
        };
        self.say(message);
        let answer = wait(&answer, limit, cancel).unwrap_or_else(|| Err(self.gone()));
        if matches!(answer, Err(McpError::Silent(_) | McpError::Stopped)) {
            if let Some(waiting) = locked(&self.waiting).as_mut() {
                waiting.remove(&id);
            }
            self.say(&json!({
                "jsonrpc": "2.0", "method": "notifications/cancelled", "params": { "requestId": id },
            }));
        }
        answer
    }

    fn gone(&self) -> McpError {
        let why = locked(&self.complaint).clone();
        McpError::Gone(if why.is_empty() {
            "it ended".to_owned()
        } else {
            why
        })
    }
}

/// The answer; `None` when nobody is there to give one.
fn wait(
    answer: &Receiver<Result<Value, McpError>>,
    limit: Duration,
    cancel: &Cancel,
) -> Option<Result<Value, McpError>> {
    let until = Instant::now() + limit;
    loop {
        match answer.recv_timeout(Duration::from_millis(100)) {
            Ok(answer) => return Some(answer),
            Err(RecvTimeoutError::Disconnected) => return None,
            Err(RecvTimeoutError::Timeout) if cancel.is_cancelled() => {
                return Some(Err(McpError::Stopped));
            }
            Err(RecvTimeoutError::Timeout) if Instant::now() >= until => {
                return Some(Err(McpError::Silent(limit.as_secs())));
            }
            Err(RecvTimeoutError::Timeout) => {}
        }
    }
}

fn put(stdin: &Mutex<ChildStdin>, message: &Value) {
    let mut stdin = locked(stdin);
    // That it is gone is seen by whoever reads from it.
    let _ = writeln!(stdin, "{message}").and_then(|()| stdin.flush());
}

/// What a server that asks us something hears: that we are here, and nothing else.
fn reply_to(id: &Value, message: &Value) -> Value {
    if message.get("method").and_then(Value::as_str) == Some("ping") {
        return json!({ "jsonrpc": "2.0", "id": id, "result": Map::new() });
    }
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": "cdeck does not offer that" } })
}

#[cfg(test)]
#[cfg(unix)]
pub(crate) mod tests {
    use super::*;

    /// A server in shell: modern when it knows `server/discover`, else of the kind before.
    pub fn fake(modern: bool) -> Server {
        let script = r#"
id() { local r=${1#*'"id":'}; echo "${r%%,*}"; }
while IFS= read -r l; do case $l in
*server/discover*) if [ MODERN = true ]; then echo "{\"jsonrpc\":\"2.0\",\"id\":$(id "$l"),\"result\":{\"supportedVersions\":[\"2026-07-28\"],\"instructions\":\"be kind\"}}"; else echo "{\"jsonrpc\":\"2.0\",\"id\":$(id "$l"),\"error\":{\"code\":-32601,\"message\":\"what?\"}}"; fi;;
*'"initialize"'*) echo '{"jsonrpc":"2.0","id":"s1","method":"roots/list"}'; echo "{\"jsonrpc\":\"2.0\",\"id\":$(id "$l"),\"result\":{\"protocolVersion\":\"2025-06-18\",\"instructions\":\"be kind\"}}";;
*tools/list*cursor*) echo "{\"jsonrpc\":\"2.0\",\"id\":$(id "$l"),\"result\":{\"tools\":[{\"name\":\"hang\"}]}}";;
*tools/list*) echo "{\"jsonrpc\":\"2.0\",\"id\":$(id "$l"),\"result\":{\"tools\":[{\"name\":\"echo\",\"description\":\"Says it back\",\"inputSchema\":{\"type\":\"object\"}}],\"nextCursor\":\"2\"}}";;
*tools/call*'"echo"'*) echo "{\"jsonrpc\":\"2.0\",\"id\":$(id "$l"),\"result\":{\"content\":[{\"type\":\"text\",\"text\":\"$WHO said it\"}]}}";;
*tools/call*'"die"'*) echo "no more" >&2; exit 1;;
esac; done"#;
        Server {
            name: "fake".into(),
            how: How::Program {
                command: "bash".into(),
                args: vec!["-c".into(), script.replace("MODERN", &modern.to_string())],
                env: [("WHO".to_owned(), "it".to_owned())].into(),
            },
        }
    }

    pub fn plain_command(command: &str, args: &[String]) -> Command {
        let mut out = Command::new(command);
        out.args(args);
        out
    }

    #[tokio::test]
    async fn a_server_of_either_kind_says_what_it_offers_and_is_called() {
        let runtime = tokio::runtime::Handle::current();
        tokio::task::spawn_blocking(move || {
            for modern in [true, false] {
                let client = Client::start(&fake(modern), &runtime, &plain_command).unwrap();
                assert_eq!(client.era == Era::Modern, modern);
                assert_eq!(client.card.instructions, "be kind");
                let names: Vec<&str> = client.card.tools.iter().map(|t| &*t.name).collect();
                assert_eq!(names, ["echo", "hang"]);
                let no = Cancel::default();
                let said = client.call("echo", &json!({}), &no).unwrap();
                assert_eq!(said["content"][0]["text"], "it said it");
                let stop = Cancel::default();
                stop.cancel();
                let stopped = client.call("hang", &json!({}), &stop);
                assert_eq!(stopped, Err(McpError::Stopped));
                let gone = client.call("die", &json!({}), &no).unwrap_err();
                assert!(matches!(gone, McpError::Gone(_)), "{gone}");
                std::thread::sleep(Duration::from_millis(100));
                assert!(client.is_gone());
            }
        })
        .await
        .unwrap();
    }

    #[test]
    fn an_answer_is_found_in_every_form_it_comes_in() {
        let ok = |body: &str| answer_in(body.as_bytes(), 7).unwrap().unwrap()["a"] == 1;
        assert!(ok(r#"{"id":7,"result":{"a":1}}"#));
        assert!(ok(r#"[{"id":6,"result":{}},{"id":7,"result":{"a":1}}]"#));
        assert!(ok(
            "event: message\ndata: {\"method\":\"x\"}\n\ndata: {\"id\":7,\r\ndata: \"result\":{\"a\":1}}\n\n"
        ));
        assert!(answer_in(b"<html>", 7).is_none());
        assert!(
            answer_in(br#"{"id":7,"error":{"code":-1,"message":"no"}}"#, 7)
                .unwrap()
                .is_err()
        );
    }

    #[test]
    fn a_servers_entry_is_read_with_its_variables() {
        let var = |name: &str| (name == "KEY").then(|| "k".to_owned());
        let entry =
            json!({"type":"http","url":"https://x/${KEY}","headers":{"A":"${NONE:-d} ${KEY}"}});
        let server = Server::of("s", &entry, &var).unwrap();
        assert_eq!(
            server.how,
            How::Http {
                url: "https://x/k".into(),
                headers: [("A".to_owned(), "d k".to_owned())].into(),
            }
        );
        assert!(!server.mark().contains('k') || server.mark().len() == 24);
        assert!(Server::of("s", &json!({"args":[]}), &var).is_none());
        assert_eq!(plain("ok"), "ok");
        assert_eq!(plain("é"), "=?base64?w6k=?=");
    }
}
