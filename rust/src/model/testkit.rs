//! Test scaffolding every area shares: a local HTTP server that answers each
//! request with a handler and records what it was asked. Nothing here touches a
//! real login, Keychain item or service.
// Test scaffolding: its helpers unwrap by design (a broken fake should fail the test loudly).
#![allow(clippy::must_use_candidate, clippy::missing_panics_doc)]

use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};

use serde_json::Value;

/// One request a stand-in HTTP server saw.
#[derive(Debug, Clone)]
pub struct Seen {
    pub method: String,
    /// Path and query, as sent.
    pub target: String,
    pub headers: Vec<(String, String)>,
    pub body: String,
    pub bytes: Vec<u8>,
}

impl Seen {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    pub fn query(&self, name: &str) -> Option<String> {
        url::Url::parse(&format!("http://x{}", self.target))
            .ok()?
            .query_pairs()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.into_owned())
    }

    pub fn path(&self) -> &str {
        self.target.split('?').next().unwrap_or_default()
    }

    pub fn form(&self, name: &str) -> Option<String> {
        url::form_urlencoded::parse(self.body.as_bytes())
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.into_owned())
    }
}

/// The daemon answered in this process, by the areas themselves (`cdeck::answer`),
/// on `home` and `env`; every call is appended to `seen` as `METHOD path`.
pub fn in_process_daemon<'a>(
    home: &'a crate::model::paths::Home,
    env: &'a crate::model::env::Env,
    seen: &'a Mutex<Vec<String>>,
) -> impl Fn(&str, &str, Option<&Value>) -> crate::model::api::Reply + 'a {
    move |method, path, body| {
        seen.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(format!("{method} {path}"));
        let emit = |_: Value| {};
        let ctx = crate::model::api::Ctx {
            home,
            env,
            emit: &emit,
        };
        crate::answer(
            &ctx,
            &crate::model::api::Call::at(method, path, body.cloned().unwrap_or(Value::Null)),
        )
        .unwrap_or_else(|| {
            Err(crate::model::api::ApiError::not_found(format!(
                "`{path}` is not a call of the API"
            )))
        })
    }
}

/// What a stand-in server answers: JSON unless a `content-type` header says otherwise.
#[derive(Debug, Clone)]
pub struct Answer {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Answer {
    pub fn ok(body: &Value) -> Self {
        Self::status(200, &body.to_string())
    }

    pub fn status(status: u16, body: &str) -> Self {
        Self::bytes(status, body.as_bytes().to_vec())
    }

    pub fn bytes(status: u16, body: Vec<u8>) -> Self {
        Self {
            status,
            headers: Vec::new(),
            body,
        }
    }

    #[must_use]
    pub fn with_header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.to_owned(), value.to_owned()));
        self
    }
}

pub type Requests = Arc<Mutex<Vec<Seen>>>;

/// The next request; `None`: the line was closed without one.
fn heard(stream: &TcpStream) -> Option<Seen> {
    let mut reader = BufReader::new(stream);
    let mut line = || {
        let mut line = String::new();
        reader.read_line(&mut line).ok()?;
        Some(line.trim_end().to_owned()).filter(|line| !line.is_empty())
    };
    let first = line()?;
    let mut parts = first.split_whitespace().map(ToOwned::to_owned);
    let (method, target) = (parts.next()?, parts.next()?);
    let headers: Vec<(String, String)> = std::iter::from_fn(line)
        .filter_map(|header| {
            let (name, value) = header.split_once(':')?;
            Some((name.to_owned(), value.trim().to_owned()))
        })
        .collect();
    let length = headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("content-length"));
    let mut bytes = vec![0; length.map_or(0, |(_, length)| length.parse().unwrap())];
    reader.read_exact(&mut bytes).unwrap();
    Some(Seen {
        method,
        target,
        headers,
        body: String::from_utf8_lossy(&bytes).into_owned(),
        bytes,
    })
}

fn say(stream: &mut TcpStream, answer: &Answer) -> std::io::Result<()> {
    let mut all = Vec::new();
    write!(all, "HTTP/1.1 {} X\r\n", answer.status)?;
    let is_type = |(name, _): &(String, String)| name.eq_ignore_ascii_case("content-type");
    if !answer.headers.iter().any(is_type) {
        write!(all, "content-type: application/json\r\n")?;
    }
    for (name, value) in &answer.headers {
        write!(all, "{name}: {value}\r\n")?;
    }
    let length = answer.body.len();
    write!(all, "content-length: {length}\r\nconnection: close\r\n\r\n")?;
    all.extend(&answer.body);
    stream.write_all(&all)
}

/// A local HTTP server answering with `handler`; returns its base address and what it was asked.
pub fn http_server(handler: impl Fn(&Seen) -> Answer + Send + 'static) -> (String, Requests) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let seen: Requests = Arc::default();
    let log = Arc::clone(&seen);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let Some(request) = heard(&stream) else {
                continue;
            };
            let answer = handler(&request);
            log.lock().unwrap().push(request);
            // Whoever asked may be gone.
            let _ = say(&mut stream, &answer);
        }
    });
    (base, seen)
}

/// A client as it comes.
pub fn web_client() -> reqwest::Client {
    super::web::client().build().unwrap()
}

/// The same, for a thread that may wait.
pub fn waiting_client() -> reqwest::blocking::Client {
    super::web::waiting().build().unwrap()
}

pub fn fetch(url: impl reqwest::IntoUrl) -> reqwest::Result<reqwest::blocking::Response> {
    waiting_client().get(url).send()
}
