//! The one API every client speaks: the daemon serves it under
//! `/__cdeck/api/`, and the CLI, the console and the editor extension call it.
//! An area (profiles, sync, services, ...) answers the calls whose path it owns
//! and returns `None` for the rest, so the daemon asks each area in turn.
//!
//! [`Client`] is the command line's side: a blocking call over the loopback,
//! authenticated with the router token, so a CLI command is parse, call, print.
//! It asks in HTTP/1.0, to which nobody may answer in chunks: a body is what comes
//! until its length, or the end.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

use serde_json::Value;

use crate::model::paths::Home;
use crate::model::router_state::RouterState;

/// One call, after the control plane admitted it.
#[derive(Debug, Clone)]
pub struct Call {
    /// `GET`, `POST`, `PUT`, `PATCH` or `DELETE`.
    pub method: String,
    /// The path after `/__cdeck/api/`, e.g. `profiles/work`.
    pub path: String,
    /// The query string's pairs, decoded.
    pub query: Vec<(String, String)>,
    /// The JSON body (`Null` when none was sent).
    pub body: Value,
}

impl Call {
    #[must_use]
    pub fn new(method: &str, path: &str, body: Value) -> Self {
        Self {
            method: method.to_owned(),
            path: path.trim_matches('/').to_owned(),
            query: Vec::new(),
            body,
        }
    }

    /// The path's segments: `profiles/work/login` is `["profiles", "work", "login"]`.
    /// A call to a path that may carry a query string (`pin?dir=...`), decoded
    /// as the daemon decodes the one it is sent.
    #[must_use]
    pub fn at(method: &str, path_and_query: &str, body: Value) -> Self {
        let (path, query) = match path_and_query.split_once('?') {
            Some((path, query)) => (path, query),
            None => (path_and_query, ""),
        };
        let mut call = Self::new(method, path, body);
        call.query = url::form_urlencoded::parse(query.as_bytes())
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
        call
    }

    #[must_use]
    pub fn segments(&self) -> Vec<&str> {
        self.path.split('/').filter(|s| !s.is_empty()).collect()
    }

    #[must_use]
    pub fn query(&self, name: &str) -> Option<&str> {
        self.query
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }

    /// Whether the call changes state (anything but `GET`), so the console's writes need CSRF.
    #[must_use]
    pub fn writes(&self) -> bool {
        self.method != "GET"
    }

    /// A string field of the body.
    #[must_use]
    pub fn field(&self, name: &str) -> Option<&str> {
        self.body.get(name).and_then(Value::as_str)
    }

    /// A boolean field of the body (absent is false).
    #[must_use]
    pub fn flag(&self, name: &str) -> bool {
        self.body
            .get(name)
            .and_then(Value::as_bool)
            .unwrap_or(false)
    }
}

/// Why a call failed. The message is for a person; the hint says what to do.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct ApiError {
    pub kind: ErrorKind,
    pub message: String,
    pub hint: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    /// The call names something that does not exist (404).
    NotFound,
    /// The call is malformed or names an impossible change (400).
    Invalid,
    /// Who asks has not shown who they are (401).
    Unknown,
    /// Who asks may not do that (403).
    Forbidden,
    /// The change collides with the machine's state (409).
    Conflict,
    /// A login, key or the network refused (502).
    Upstream,
    /// Anything else (500).
    Internal,
}

impl ErrorKind {
    #[must_use]
    pub fn status(self) -> u16 {
        match self {
            Self::NotFound => 404,
            Self::Invalid => 400,
            Self::Unknown => 401,
            Self::Forbidden => 403,
            Self::Conflict => 409,
            Self::Upstream => 502,
            Self::Internal => 500,
        }
    }

    #[must_use]
    pub fn from_status(status: u16) -> Self {
        match status {
            404 => Self::NotFound,
            400 | 401 | 403 | 405 => Self::Invalid,
            409 => Self::Conflict,
            502..=504 => Self::Upstream,
            _ => Self::Internal,
        }
    }
}

impl ApiError {
    #[must_use]
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            hint: None,
        }
    }

    #[must_use]
    pub fn with_hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }

    #[must_use]
    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::NotFound, message)
    }

    #[must_use]
    pub fn invalid(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Invalid, message)
    }

    #[must_use]
    pub fn conflict(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Conflict, message)
    }

    #[must_use]
    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Internal, message)
    }

    /// The error as the daemon sends it: `{"error": message, "hint": hint}`.
    #[must_use]
    pub fn to_value(&self) -> Value {
        match &self.hint {
            Some(hint) => serde_json::json!({ "error": self.message, "hint": hint }),
            None => serde_json::json!({ "error": self.message }),
        }
    }
}

impl From<std::io::Error> for ApiError {
    fn from(error: std::io::Error) -> Self {
        Self::internal(error.to_string())
    }
}

/// What an area answers.
pub type Reply = Result<Value, ApiError>;

/// `text` safe inside a query string's value: unreserved bytes kept, and `/` too
/// (a path stays readable in `pin?dir=/work/x`), everything else percent-encoded.
/// The one encoder of query values (`main`'s `api unpin`, `pin --clear`).
#[must_use]
pub fn query_value(text: &str) -> String {
    text.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-_.~/".contains(&b) {
                char::from(b).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}

/// What a command needs from the daemon: one call. [`Client`] speaks HTTP to the
/// running daemon; a test's closure answers from the areas in this process.
pub trait Api {
    fn call(&self, method: &str, path: &str, body: Option<&Value>) -> Reply;

    fn get(&self, path: &str) -> Reply {
        self.call("GET", path, None)
    }

    fn post(&self, path: &str, body: &Value) -> Reply {
        self.call("POST", path, Some(body))
    }

    fn put(&self, path: &str, body: &Value) -> Reply {
        self.call("PUT", path, Some(body))
    }

    fn delete(&self, path: &str) -> Reply {
        self.call("DELETE", path, None)
    }
}

impl Api for Client {
    fn call(&self, method: &str, path: &str, body: Option<&Value>) -> Reply {
        Client::call(self, method, path, body)
    }
}

impl<F> Api for F
where
    F: Fn(&str, &str, Option<&Value>) -> Reply,
{
    fn call(&self, method: &str, path: &str, body: Option<&Value>) -> Reply {
        self(method, path, body)
    }
}

/// What an area's handler is given besides the call: the daemon's home and
/// environment, and a way to announce a change on `api/events`.
pub struct Ctx<'a> {
    pub home: &'a Home,
    pub env: &'a crate::model::env::Env,
    /// Announce a change (`{"kind": "profiles", ...}`); every open console and the extension refresh.
    pub emit: &'a (dyn Fn(Value) + Send + Sync),
}

type Announcer = std::sync::Arc<dyn Fn(Value) + Send + Sync>;

static ANNOUNCER: std::sync::Mutex<Option<Announcer>> = std::sync::Mutex::new(None);

/// The daemon's change feed for work that outlives a call (a sign-in that
/// waits for a browser): the daemon sets it once, a background thread uses it
/// where a handler would use `Ctx::emit`.
pub fn set_announcer(announcer: impl Fn(Value) + Send + Sync + 'static) {
    *ANNOUNCER
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(std::sync::Arc::new(announcer));
}

/// Announce a change from a background thread; nobody following (or no daemon) is not an error.
pub fn announce(event: Value) {
    let announcer = ANNOUNCER
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    if let Some(tell) = announcer {
        tell(event);
    }
}

/// Why a request failed, without its address: that may hold more than the words around it need.
#[must_use]
pub fn reason(error: &reqwest::Error) -> String {
    if error.is_timeout() {
        return "it took too long".to_owned();
    }
    let mut inner: &dyn std::error::Error = error;
    while let Some(source) = inner.source() {
        inner = source;
    }
    inner.to_string()
}

/// The command line's connection to the running daemon.
pub struct Client {
    address: SocketAddr,
    token: String,
    /// What a path is put after: `at/<machine>/` where another machine is meant.
    at: String,
    /// The line of each call that says what it got for the six digits, if it has given them.
    pass: String,
    timeout: Duration,
}

impl Client {
    /// The daemon this home's `router.json` names, if its process is alive.
    pub fn connect(home: &Home) -> Result<Self, ApiError> {
        let state = RouterState::read(home).ok_or_else(|| {
            ApiError::new(ErrorKind::Upstream, "the cdeck daemon is not running").with_hint(
                "Start it with `cdeck setup services`, or run `cdeck router serve` in a terminal.",
            )
        })?;
        Ok(Self {
            address: SocketAddr::from(([127, 0, 0, 1], state.port)),
            token: state.token,
            at: String::new(),
            pass: String::new(),
            timeout: Duration::from_secs(30),
        })
    }

    /// A client for a daemon at `address` holding `token` (tests, scratch homes).
    #[must_use]
    pub fn at(address: SocketAddr, token: &str) -> Self {
        Self {
            address,
            token: token.to_owned(),
            at: String::new(),
            pass: String::new(),
            timeout: Duration::from_secs(30),
        }
    }

    /// The daemon's port (for a console link minted from it).
    #[must_use]
    pub fn port(&self) -> u16 {
        self.address.port()
    }

    /// The router token that proves this is the command line (a console link is minted with it).
    #[must_use]
    pub fn token(&self) -> &str {
        &self.token
    }

    /// `POST use {name}`: the account new sessions start on.
    pub fn use_account(&self, name: &str) -> Reply {
        self.post("use", &serde_json::json!({ "name": name }))
    }

    /// `POST router/on {balanced}`: routing on, in a mode. The consent to the risk is the
    /// caller's (the command line asks before it calls this); the daemon takes the write
    /// and reads only `balanced`, so no consent flag is sent.
    pub fn routing_on(&self, balanced: bool) -> Reply {
        self.post("router/on", &serde_json::json!({ "balanced": balanced }))
    }

    /// `POST router/off`: new sessions start unrouted; the daemon keeps running.
    pub fn routing_off(&self) -> Reply {
        self.post("router/off", &Value::Null)
    }

    /// `POST profiles/{name}/lock {forMs?, why?}`: an account out of contention until
    /// unlocked (`for_ms` none) or for a while.
    pub fn lock(&self, name: &str, for_ms: Option<u64>, why: Option<&str>) -> Reply {
        self.post(
            &format!("profiles/{name}/lock"),
            &serde_json::json!({ "forMs": for_ms, "why": why }),
        )
    }

    /// `DELETE profiles/{name}/lock`.
    pub fn unlock(&self, name: &str) -> Reply {
        self.delete(&format!("profiles/{name}/lock"))
    }

    /// `PUT profiles/{name}/harness`: `None` is the usual one of such an account.
    pub fn run_on(&self, name: &str, harness: Option<&str>) -> Reply {
        self.call(
            "PUT",
            &format!("profiles/{name}/harness"),
            Some(&serde_json::json!({ "harness": harness })),
        )
    }

    /// The same calls to another machine of the deck, by its id or its label: the daemon here
    /// passes them on.
    #[must_use]
    pub fn on(mut self, machine: &str) -> Self {
        self.at = format!("at/{}/", super::js::encode_uri_component(machine));
        self
    }

    /// The same calls by somebody who has given the six digits and got `pass` for them.
    #[must_use]
    pub fn with_pass(mut self, pass: &str) -> Self {
        self.pass = format!("X-Cdeck-Pass: {pass}\r\n");
        self
    }

    /// The same client with a longer or shorter wait for the reply.
    #[must_use]
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    pub fn get(&self, path: &str) -> Reply {
        self.call("GET", path, None)
    }

    pub fn post(&self, path: &str, body: &Value) -> Reply {
        self.call("POST", path, Some(body))
    }

    pub fn put(&self, path: &str, body: &Value) -> Reply {
        self.call("PUT", path, Some(body))
    }

    pub fn patch(&self, path: &str, body: &Value) -> Reply {
        self.call("PATCH", path, Some(body))
    }

    pub fn delete(&self, path: &str) -> Reply {
        self.call("DELETE", path, None)
    }

    /// One call to `/__cdeck/api/<path>` (`path` may carry a query string).
    pub fn call(&self, method: &str, path: &str, body: Option<&Value>) -> Reply {
        let body = body.map(Value::to_string).unwrap_or_default();
        let raw = self.exchange(method, path, "", body.as_bytes())?;
        Ok(serde_json::from_slice(&raw).unwrap_or(Value::Null))
    }

    /// The first `max` bytes of what `path` names, as they are.
    pub fn bytes(&self, path: &str, max: usize) -> Result<Vec<u8>, ApiError> {
        let range = format!("Range: bytes=0-{}\r\n", max.saturating_sub(1));
        self.exchange("GET", path, &range, b"")
    }

    /// Give the daemon bytes as they are.
    pub fn send(&self, path: &str, bytes: &[u8]) -> Reply {
        let raw = self.exchange("POST", path, "", bytes)?;
        Ok(serde_json::from_slice(&raw).unwrap_or(Value::Null))
    }

    /// One call and its reply's body. `headers` are whole lines, each with its end.
    fn exchange(
        &self,
        method: &str,
        path: &str,
        headers: &str,
        payload: &[u8],
    ) -> Result<Vec<u8>, ApiError> {
        let mut stream = self.open()?;
        let head = format!(
            "{method} /__cdeck/api/{}{} HTTP/1.0\r\nHost: 127.0.0.1:{}\r\nAuthorization: Bearer {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{headers}{}Connection: close\r\n\r\n",
            self.at,
            path.trim_start_matches('/'),
            self.address.port(),
            self.token,
            payload.len(),
            self.pass
        );
        stream
            .write_all(head.as_bytes())
            .and_then(|()| stream.write_all(payload))
            .map_err(|e| unreachable_daemon(&e))?;
        let mut reader = BufReader::new(stream);
        let (status, length) = read_head(&mut reader)?;
        let mut raw = Vec::new();
        match length {
            Some(n) => {
                raw.resize(n, 0);
                reader.read_exact(&mut raw)
            }
            None => reader.read_to_end(&mut raw).map(|_| ()),
        }
        .map_err(|e| unreachable_daemon(&e))?;
        if (200..300).contains(&status) {
            return Ok(raw);
        }
        let value: Value = serde_json::from_slice(&raw).unwrap_or(Value::Null);
        let message = value
            .get("error")
            .and_then(Value::as_str)
            .map_or_else(|| format!("the daemon answered {status}"), str::to_owned);
        let mut error = ApiError::new(ErrorKind::from_status(status), message);
        error.hint = value.get("hint").and_then(Value::as_str).map(str::to_owned);
        Err(error)
    }

    /// Follow `api/<path>` as server-sent events, calling `each` with every event's
    /// JSON data until it returns `false` or the daemon closes the stream.
    pub fn follow(&self, path: &str, mut each: impl FnMut(Value) -> bool) -> Result<(), ApiError> {
        let mut stream = self.open()?;
        stream
            .set_read_timeout(None)
            .map_err(|e| unreachable_daemon(&e))?;
        let head = format!(
            "GET /__cdeck/api/{}{} HTTP/1.0\r\nHost: 127.0.0.1:{}\r\nAuthorization: Bearer {}\r\nAccept: text/event-stream\r\nConnection: close\r\n\r\n",
            self.at,
            path.trim_start_matches('/'),
            self.address.port(),
            self.token
        );
        stream
            .write_all(head.as_bytes())
            .map_err(|e| unreachable_daemon(&e))?;
        let mut reader = BufReader::new(stream);
        let (status, _) = read_head(&mut reader)?;
        if status != 200 {
            return Err(ApiError::new(
                ErrorKind::from_status(status),
                format!("the daemon answered {status} to {path}"),
            ));
        }
        let mut line = String::new();
        loop {
            line.clear();
            if reader
                .read_line(&mut line)
                .map_err(|e| unreachable_daemon(&e))?
                == 0
            {
                return Ok(());
            }
            if let Some(data) = line.trim_end().strip_prefix("data:")
                && let Ok(value) = serde_json::from_str(data.trim())
                && !each(value)
            {
                return Ok(());
            }
        }
    }

    fn open(&self) -> Result<TcpStream, ApiError> {
        let stream = TcpStream::connect_timeout(&self.address, Duration::from_secs(2))
            .map_err(|e| not_reached(&e))?;
        stream
            .set_read_timeout(Some(self.timeout))
            .and_then(|()| stream.set_nodelay(true))
            .map_err(|e| unreachable_daemon(&e))?;
        Ok(stream)
    }
}

fn unreachable_daemon(error: &std::io::Error) -> ApiError {
    // A read that ran into the client's limit: "would block" on Unix, "timed out" on Windows.
    if matches!(
        error.kind(),
        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
    ) {
        return ApiError::new(
            ErrorKind::Upstream,
            "the cdeck daemon has not answered yet; what you asked for may still be under way",
        )
        .with_hint("`cdeck router status` shows whether it runs.");
    }
    not_reached(error)
}

/// Nothing was asked: also where the way to it ran into the limit, as on Windows, which tries a
/// closed port for two seconds.
fn not_reached(error: &std::io::Error) -> ApiError {
    ApiError::new(
        ErrorKind::Upstream,
        format!("could not reach the cdeck daemon: {error}"),
    )
    .with_hint("`cdeck router status` shows whether it runs.")
}

/// The status line and the content length (none for a body that ends with the connection).
fn read_head(reader: &mut impl BufRead) -> Result<(u16, Option<usize>), ApiError> {
    let mut line = String::new();
    reader
        .read_line(&mut line)
        .map_err(|e| unreachable_daemon(&e))?;
    let status = line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| ApiError::internal(format!("the daemon's reply was not HTTP: {line:?}")))?;
    let mut length = None;
    loop {
        line.clear();
        reader
            .read_line(&mut line)
            .map_err(|e| unreachable_daemon(&e))?;
        let header = line.trim_end();
        if header.is_empty() {
            return Ok((status, length));
        }
        if let Some((name, value)) = header.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            length = value.trim().parse().ok();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    fn reply(status: &str, body: &str) -> String {
        format!(
            "HTTP/1.1 {status}\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
    }

    /// How a server may cut a body of unknown length for whoever speaks HTTP/1.1.
    fn in_chunks(reply: &str) -> String {
        let (head, body) = reply.split_once("\r\n\r\n").unwrap();
        if head.contains("Content-Length") {
            return reply.to_owned();
        }
        let (one, two) = body.split_at(8);
        let chunk = |part: &str| format!("{:x}\r\n{part}\r\n", part.len());
        let chunks = [chunk(one), chunk(two)].concat();
        format!("{head}\r\nTransfer-Encoding: chunked\r\n\r\n{chunks}0\r\n\r\n")
    }

    fn serve_once(reply: String) -> SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 4096];
            let read = stream.read(&mut buf).unwrap_or_default();
            let asked = String::from_utf8_lossy(&buf[..read]).into_owned();
            let sent = if asked.contains(" HTTP/1.0\r\n") {
                reply
            } else {
                in_chunks(&reply)
            };
            stream.write_all(sent.as_bytes()).unwrap();
            stream.shutdown(std::net::Shutdown::Write).unwrap();
            // Closed with something unread, Windows throws away what the reader has not taken yet.
            let _ = std::io::copy(&mut stream, &mut std::io::sink());
        });
        address
    }

    /// The typed calls, as the daemon reads them: no consent flag on `router/on` (the daemon
    /// takes the write; the caller asked), `{name}` on `use`, and the lock's two fields.
    #[test]
    fn the_typed_calls_carry_the_bodies_the_daemon_reads() {
        use crate::model::testkit::{Answer, http_server};
        let (url, seen) = http_server(|_| Answer::ok(&serde_json::json!({})));
        let address: SocketAddr = url.trim_start_matches("http://").parse().unwrap();
        let client = Client::at(address, "t");
        client.routing_on(true).unwrap();
        client.routing_off().unwrap();
        client.post("off", &Value::Null).unwrap();
        client.post("on", &Value::Null).unwrap();
        client.use_account("work").unwrap();
        client.lock("side", Some(3_600_000), Some("busy")).unwrap();
        client.lock("side", None, None).unwrap();
        client.unlock("side").unwrap();
        let seen = seen.lock().unwrap();
        let call = |n: usize| {
            let request = &seen[n];
            (
                format!("{} {}", request.method, request.path()),
                request.body.clone(),
            )
        };
        assert_eq!(
            call(0),
            (
                "POST /__cdeck/api/router/on".into(),
                r#"{"balanced":true}"#.into()
            )
        );
        assert_eq!(call(1).0, "POST /__cdeck/api/router/off");
        assert_eq!(call(2).0, "POST /__cdeck/api/off");
        assert_eq!(call(3).0, "POST /__cdeck/api/on");
        assert_eq!(
            call(4),
            ("POST /__cdeck/api/use".into(), r#"{"name":"work"}"#.into())
        );
        assert_eq!(
            call(5),
            (
                "POST /__cdeck/api/profiles/side/lock".into(),
                r#"{"forMs":3600000,"why":"busy"}"#.into()
            )
        );
        assert_eq!(call(6).1, r#"{"forMs":null,"why":null}"#);
        assert_eq!(call(7).0, "DELETE /__cdeck/api/profiles/side/lock");
    }

    #[test]
    fn a_success_is_the_json_body() {
        let address = serve_once(reply("200 OK", r#"{"ok":true}"#));
        let value = Client::at(address, "t").get("state").unwrap();
        assert_eq!(value["ok"], true);
    }

    #[test]
    fn a_daemon_that_is_slow_to_answer_is_not_called_unreachable() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let slow =
            Client::at(listener.local_addr().unwrap(), "t").with_timeout(Duration::from_millis(20));
        let error = slow.post("fleet/note", &Value::Null).unwrap_err();
        assert!(error.message.contains("not answered yet"), "{error}");
        drop(listener);
        let error = slow.get("state").unwrap_err();
        assert!(error.message.contains("could not reach"), "{error}");
    }

    #[test]
    fn a_refusal_carries_the_message_hint_and_kind() {
        let address = serve_once(reply(
            "409 Conflict",
            r#"{"error":"taken","hint":"pick one"}"#,
        ));
        let error = Client::at(address, "t")
            .post("use", &Value::Null)
            .unwrap_err();
        assert_eq!(error.kind, ErrorKind::Conflict);
        assert_eq!(error.message, "taken");
        assert_eq!(error.hint.as_deref(), Some("pick one"));
    }

    #[test]
    fn events_are_followed_until_the_reader_stops() {
        let address = serve_once(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\ndata: {\"n\":1}\n\ndata: {\"n\":2}\n\ndata: {\"n\":3}\n\n"
                .to_owned(),
        );
        let mut seen = Vec::new();
        Client::at(address, "t")
            .follow("events", |v| {
                seen.push(v["n"].as_i64().unwrap());
                seen.len() < 2
            })
            .unwrap();
        assert_eq!(seen, [1, 2]);
    }
    #[test]
    fn query_values_keep_their_slashes_and_encode_the_rest() {
        assert_eq!(query_value("/a b/ü&x"), "/a%20b/%C3%BC%26x");
        assert_eq!(query_value("/work/x"), "/work/x");
    }

    #[test]
    fn a_call_to_a_path_with_a_query_decodes_it_as_the_daemon_does() {
        let call = Call::at("DELETE", "/pin?dir=%2Fa%20b&x=1", Value::Null);
        assert_eq!(call.path, "pin");
        assert_eq!(call.query("dir"), Some("/a b"));
        assert_eq!(call.query("x"), Some("1"));
        assert_eq!(Call::at("GET", "profiles", Value::Null).query.len(), 0);
    }
}
