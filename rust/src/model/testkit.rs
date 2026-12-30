//! Test scaffolding every area shares: a local HTTP server that answers each
//! request with a handler and records what it was asked. Nothing here touches a
//! real login, Keychain item or service.
// Test scaffolding: its helpers unwrap by design (a broken fake should fail the test loudly).
#![allow(clippy::must_use_candidate, clippy::missing_panics_doc)]

use std::fmt::Write as _;
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::TcpListener;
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

/// A local HTTP server answering with `handler`; returns its base address and what it was asked.
pub fn http_server(handler: impl Fn(&Seen) -> Answer + Send + 'static) -> (String, Requests) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let seen: Requests = Arc::default();
    let log = Arc::clone(&seen);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap_or(0) == 0 {
                continue;
            }
            let mut parts = line.split_whitespace();
            let (method, target) = (
                parts.next().unwrap().to_owned(),
                parts.next().unwrap().to_owned(),
            );
            let (mut headers, mut length) = (Vec::new(), 0);
            loop {
                let mut header = String::new();
                reader.read_line(&mut header).unwrap();
                let header = header.trim_end().to_owned();
                if header.is_empty() {
                    break;
                }
                if let Some((k, v)) = header.split_once(':') {
                    if k.eq_ignore_ascii_case("content-length") {
                        length = v.trim().parse().unwrap();
                    }
                    headers.push((k.to_owned(), v.trim().to_owned()));
                }
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            let request = Seen {
                method,
                target,
                headers,
                body: String::from_utf8_lossy(&body).into_owned(),
            };
            let answer = handler(&request);
            log.lock().unwrap().push(request);
            let typed = answer
                .headers
                .iter()
                .any(|(k, _)| k.eq_ignore_ascii_case("content-type"));
            let mut head = format!("HTTP/1.1 {} X\r\n", answer.status);
            if !typed {
                head.push_str("content-type: application/json\r\n");
            }
            for (name, value) in &answer.headers {
                let _ = write!(head, "{name}: {value}\r\n");
            }
            let _ = write!(
                head,
                "content-length: {}\r\nconnection: close\r\n\r\n",
                answer.body.len()
            );
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(&answer.body);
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
