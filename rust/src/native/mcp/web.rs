//! A server at an address: each message is a request of its own, whose answer comes back with it
//! or over a stream. By the way of 2024, everything that the server says comes over one stream.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use futures_util::future::BoxFuture;
use reqwest::{RequestBuilder, Response};
use serde_json::Value;
use tokio::sync::oneshot;

use super::inbox::{Inbox, Said};
use super::login::Login;
use super::place::Place;
use super::server::Http;
use super::{Challenge, Host, McpError, PROBE};
use crate::model::web;
use crate::providers::translate::Sse;

/// The largest answer that is read.
const ANSWER_MAX: usize = 32 * 1024 * 1024;
/// What is told of an answer that makes no sense.
const SAID_MAX: usize = 200;
pub const EVENTS: &str = "text/event-stream";

pub type Headers = BTreeMap<String, String>;

pub struct Web {
    pub client: reqwest::Client,
    pub place: Place,
    pub name: String,
    pub inbox: Arc<Inbox>,
    login: Login,
}

/// What came back with a message, beside what the inbox took.
struct Posted {
    status: u16,
    said: String,
}

/// An answer that nobody waits for any more, once this is dropped.
struct Waits<'a>(&'a Inbox, u64);

impl Drop for Waits<'_> {
    fn drop(&mut self) {
        self.0.forget(self.1);
    }
}

impl Web {
    pub fn new(
        name: &str,
        about: &Http,
        version: Option<&str>,
        host: Arc<dyn Host>,
        inbox: Arc<Inbox>,
    ) -> Result<Self, McpError> {
        Ok(Self {
            client: web::client()
                .user_agent(concat!("cdeck/", env!("CARGO_PKG_VERSION")))
                .connect_timeout(Duration::from_secs(15))
                .build()
                .map_err(|e| McpError::Gone(e.to_string()))?,
            place: Place::new(about, version),
            name: name.to_owned(),
            inbox,
            login: Login::new(name, about, host),
        })
    }

    pub async fn ask(&self, id: u64, message: &Value, headers: &Headers) -> Said {
        let ended = || McpError::Gone("its stream ended".to_owned());
        let mut answer = self.inbox.wait(id).ok_or_else(ended)?;
        let _waits = Waits(&self.inbox, id);
        let posted = tokio::select! {
            said = &mut answer => return said.unwrap_or_else(|_| Err(ended())),
            posted = self.post(message, Some(id), headers) => posted?,
        };
        if let Ok(said) = answer.try_recv() {
            return said;
        }
        if posted.status < 400 && self.place.is_sse() {
            return answer.await.unwrap_or_else(|_| Err(ended()));
        }
        Err(McpError::Http {
            status: posted.status,
            said: posted.said,
        })
    }

    pub async fn say(&self, message: &Value) {
        let sent = tokio::time::timeout(PROBE, self.post(message, None, &Headers::new())).await;
        if let Ok(Err(why)) = sent {
            tracing::debug!(server = self.name, %why, "a word to a server is lost");
        }
    }

    /// Send one message and take what comes back; `id` is that of a request.
    async fn post(
        &self,
        message: &Value,
        id: Option<u64>,
        headers: &Headers,
    ) -> Result<Posted, McpError> {
        let response = self
            .sent(&|| self.posts(&self.place.address(), message), headers)
            .await?;
        let status = response.status().as_u16();
        let session = self
            .place
            .keeps(status, header(&response, "mcp-session-id"));
        session.inspect_err(|_| self.inbox.close())?;
        if is_stream(&response) {
            self.read(response, id, None).await?;
            let said = "nothing".to_owned();
            return Ok(Posted { status, said });
        }
        let body = whole(response).await?;
        self.hear(&body, id).await;
        let said = String::from_utf8_lossy(&body);
        let said = said.trim().chars().take(SAID_MAX).collect();
        Ok(Posted { status, said })
    }

    pub fn posts(&self, at: &str, message: &Value) -> RequestBuilder {
        let accept = format!("application/json, {EVENTS}");
        self.client.post(at).header("accept", accept).json(message)
    }

    /// Give the inbox what came, and the server what it asked for.
    fn hear<'a>(&'a self, text: &[u8], id: Option<u64>) -> BoxFuture<'a, ()> {
        let answers = self.inbox.take(text, id);
        Box::pin(async move {
            for answer in answers {
                self.say(&answer).await;
            }
        })
    }

    /// Read a stream until it ends. `door` wants the first event, which names an address.
    pub async fn read(
        &self,
        mut response: Response,
        id: Option<u64>,
        mut door: Option<oneshot::Sender<String>>,
    ) -> Result<(), McpError> {
        let mut events = Sse::new();
        let mut held = 0;
        while let Some(chunk) = response.chunk().await.map_err(cut)? {
            held += chunk.len();
            for event in events.push(&chunk) {
                held = 0;
                match door.take() {
                    Some(door) => {
                        let _ = door.send(event);
                    }
                    None => self.hear(event.as_bytes(), id).await,
                }
            }
            if held > ANSWER_MAX {
                return Err(McpError::Cut("its answer is too large".to_owned()));
            }
        }
        for event in events.flush() {
            self.hear(event.as_bytes(), id).await;
        }
        Ok(())
    }

    /// Send a request with who asks; once more with a newer login where that one is refused.
    pub async fn sent(
        &self,
        ask: &(dyn Fn() -> RequestBuilder + Sync),
        headers: &Headers,
    ) -> Result<Response, McpError> {
        let mut login = self.login.headers(None).await?;
        for tried in 0.. {
            let mut request = self.place.on(ask());
            for (name, value) in headers.iter().chain(&login) {
                request = request.header(name, value);
            }
            let response = request.send().await.map_err(cut)?;
            let challenge = header(&response, "www-authenticate");
            let challenge = challenge
                .map(|text| Challenge::read(&text))
                .unwrap_or_default();
            let status = response.status().as_u16();
            if status != 401 && !(status == 403 && challenge.wants_more()) {
                return Ok(response);
            }
            let newer = self.login.headers(Some((&login, &challenge))).await?;
            // Rights that are missing are given by a new sign-in only.
            if newer == login || tried > 0 || challenge.wants_more() {
                break;
            }
            login = newer;
        }
        Err(McpError::SignIn)
    }
}

fn header(response: &Response, name: &str) -> Option<String> {
    let value = response.headers().get(name)?.to_str().ok()?;
    Some(value.to_owned())
}

pub fn is_stream(response: &Response) -> bool {
    header(response, "content-type").is_some_and(|kind| kind.starts_with(EVENTS))
}

/// All of an answer.
pub async fn whole(mut response: Response) -> Result<Vec<u8>, McpError> {
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(cut)? {
        body.extend_from_slice(&chunk);
        if body.len() > ANSWER_MAX {
            return Err(McpError::Cut("its answer is too large".to_owned()));
        }
    }
    Ok(body)
}

/// One that never reached the server may be sent again; of another it is not known what it did.
fn cut(error: reqwest::Error) -> McpError {
    let is_unsent = error.is_connect();
    let why = error.without_url().to_string();
    if is_unsent {
        McpError::Gone(why)
    } else {
        McpError::Cut(why)
    }
}

/// A header's value: as it is, or encoded when a header cannot hold it.
pub fn plain(value: &str) -> String {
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
