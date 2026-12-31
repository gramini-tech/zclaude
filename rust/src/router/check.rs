//! Running auto mode's command check for a helper's reply (see safeguard.rs):
//! the call to Claude, and the stream adapter that holds a helper's final
//! `message_delta` until the verdicts are in.

use std::time::Duration;

use bytes::{Bytes, BytesMut};
use futures_util::{Stream, StreamExt};
use http::{HeaderMap, HeaderValue};
use serde_json::{Value, json};
use tokio::sync::{Mutex, mpsc};

use crate::model::tiers::Tier;
use crate::providers::ProviderId;
use crate::router::attempt::Logins;
use crate::router::safeguard::{self, StreamCalls, ToolCall, Unavailable};

/// The tiers tried for the check, cheapest first: T4 (haiku) work, then T3 (sonnet).
const CHECK_TIERS: [Tier; 2] = [Tier::T4, Tier::T3];

/// The line every Claude Code system prompt opens with.
const CLAUDE_CODE: &str = "You are Claude Code, Anthropic's official CLI for Claude.";

/// Why a check could not be made: the reason Claude Code is given, and the detail the log keeps
/// (an HTTP status and Anthropic's error type and message, never a header or a token).
#[derive(Debug)]
struct Failed {
    kind: Unavailable,
    detail: String,
    /// The login was refused or rate-limited: another account's login may get an answer.
    elsewhere: bool,
    /// The token was refused (a 401): the account may have a newer one.
    refused: bool,
}

/// The logins a check may go with, in order: each account's name, when it is one, and the
/// headers it is sent with.
pub struct CheckLogins {
    pub source: std::sync::Arc<dyn Logins>,
    pub each: Vec<(Option<String>, HeaderMap)>,
}

/// `login` on the token that replaced its refused one, if there is one.
fn renewed(source: &dyn Logins, profile: Option<&str>, login: &HeaderMap) -> Option<HeaderMap> {
    let sent = login
        .get(http::header::AUTHORIZATION)?
        .to_str()
        .ok()?
        .strip_prefix("Bearer ")?;
    let has_another = source.again(ProviderId::Anthropic, profile, sent);
    let token = has_another.then(|| source.token(profile?).ok()).flatten()?;
    let mut next = login.clone();
    next.insert(
        http::header::AUTHORIZATION,
        HeaderValue::from_str(&format!("Bearer {token}")).ok()?,
    );
    Some(next)
}

impl Failed {
    const fn new(kind: Unavailable, detail: String) -> Self {
        Self {
            kind,
            detail,
            elsewhere: false,
            refused: false,
        }
    }

    const fn error(detail: String) -> Self {
        Self::new(Unavailable::Error, detail)
    }

    /// An error answer: worth another login when the status is about this one.
    fn answer(kind: Unavailable, status: u16, body: &Value, what: &str) -> Self {
        Self {
            kind,
            detail: format!("{what}{}", answered(status, body)),
            elsewhere: matches!(status, 401 | 403 | 429 | 529),
            refused: status == 401,
        }
    }
}

/// The headers that say which Claude Code a request comes from, carried from the session.
pub const IDENTITY: [&str; 3] = ["user-agent", "x-app", "anthropic-beta"];

/// Logins a check tries in turn, the session's own first: at most this many.
pub const CHECK_LOGINS: usize = 3;

/// A transport failure in words (connect, timeout, body), without the URL's query.
fn sent_error(error: &reqwest::Error) -> String {
    let kind = if error.is_timeout() {
        "timed out"
    } else if error.is_connect() {
        "could not connect"
    } else {
        "request failed"
    };
    // The error's own text names the URL; the check's URL holds nothing secret, but its query is
    // dropped all the same.
    let text = error.to_string();
    let text = text.split('?').next().unwrap_or(&text);
    format!("{kind}: {text}")
}

/// An error answer in words: its status, and Anthropic's error type and message when it gave them.
fn answered(status: u16, body: &Value) -> String {
    let kind = body
        .pointer("/error/type")
        .and_then(Value::as_str)
        .unwrap_or("");
    let message: String = body
        .pointer("/error/message")
        .and_then(Value::as_str)
        .unwrap_or("")
        .chars()
        .take(160)
        .collect();
    format!("{status} {kind} {message}").trim().to_owned()
}

/// Makes the check calls; one per router, the model found once and kept.
pub struct Checker {
    client: reqwest::Client,
    base: String,
    model: Mutex<Option<String>>,
}

impl Checker {
    #[must_use]
    pub fn new(client: reqwest::Client, anthropic_base: &str) -> Self {
        Self {
            client,
            base: anthropic_base.trim_end_matches('/').to_owned(),
            model: Mutex::new(None),
        }
    }

    /// The headers a check goes with: a login, and the identity of the Claude Code session the
    /// check is made for (its user agent, app and betas, as the session sent them). A
    /// subscription login answers a request without Claude Code's identity with a bare 429.
    fn headers(login: &HeaderMap) -> HeaderMap {
        let mut out = HeaderMap::new();
        for name in IDENTITY.iter().chain(&["authorization", "x-api-key"]) {
            if *name == "anthropic-beta" {
                continue;
            }
            if let Some(value) = login.get(*name) {
                out.insert(http::HeaderName::from_static(name), value.clone());
            }
        }
        out.insert(
            "anthropic-version",
            HeaderValue::from_static(crate::providers::wire::ANTHROPIC_VERSION),
        );
        out.insert(
            http::header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        );
        // The session's betas, plus the OAuth beta a subscription token is refused without.
        let mut betas = crate::providers::wire::client_betas(login);
        if login
            .get("authorization")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.starts_with("Bearer "))
            && !betas
                .iter()
                .any(|b| b == crate::providers::anthropic::OAUTH_BETA)
        {
            betas.push(crate::providers::anthropic::OAUTH_BETA.to_owned());
        }
        if !betas.is_empty()
            && let Ok(value) = HeaderValue::from_str(&betas.join(","))
        {
            out.insert("anthropic-beta", value);
        }
        out
    }

    /// The newest T4 (haiku) model this login can use (T3 if none), found once.
    async fn model(&self, login: &HeaderMap) -> Result<String, Failed> {
        let mut held = self.model.lock().await;
        if let Some(model) = held.as_ref() {
            return Ok(model.clone());
        }
        let reply = self
            .client
            .get(format!("{}/v1/models?limit=100", self.base))
            .headers(Self::headers(login))
            .timeout(Duration::from_secs(10))
            .send()
            .await
            .map_err(|e| Failed::error(format!("listing models: {}", sent_error(&e))))?;
        let status = reply.status().as_u16();
        let listing: Value = reply.json().await.unwrap_or(Value::Null);
        if !(200..300).contains(&status) {
            return Err(Failed::answer(
                Unavailable::Error,
                status,
                &listing,
                "listing models: ",
            ));
        }
        let found = CHECK_TIERS
            .iter()
            .find_map(|tier| safeguard::newest_of_tier(&listing, *tier))
            .ok_or_else(|| {
                Failed::error(
                    "listing models: no T4 or T3 (haiku or sonnet) model offered".to_owned(),
                )
            })?;
        *held = Some(found.clone());
        Ok(found)
    }

    /// Judge a reply's tool calls; the `safeguard_results` to give back.
    pub async fn check(&self, logins: &CheckLogins, calls: &[ToolCall], request: &Value) -> Value {
        // No calls: an empty verdict set, which still counts as server review.
        if calls.iter().all(|c| c.truncated) {
            return safeguard::results(calls, Ok(&std::collections::BTreeMap::new()));
        }
        // A login refused or rate-limited hands the check to the next one (a burst of helper
        // replies can outrun one account's request rate).
        let mut outcome = Err(Failed::error("no login to check with".to_owned()));
        for (tried, (profile, login)) in logins.each.iter().enumerate() {
            outcome = self.judge(login, calls, request).await;
            // The reply streamed for a while before its check: the login may have been renewed since.
            if matches!(&outcome, Err(failed) if failed.refused)
                && let Some(login) = renewed(logins.source.as_ref(), profile.as_deref(), login)
            {
                outcome = self.judge(&login, calls, request).await;
            }
            match &outcome {
                Err(failed) if failed.elsewhere && tried + 1 < logins.each.len() => {
                    tracing::debug!(detail = %failed.detail, "the command check moves to the next login");
                }
                _ => break,
            }
        }
        if let Err(failed) = &outcome {
            tracing::warn!(
                why = failed.kind.reason(),
                detail = %failed.detail,
                logins = logins.each.len(),
                calls = calls.len(),
                "the command check could not judge a helper's tool calls"
            );
        }
        safeguard::results(calls, outcome.as_ref().map_err(|e| e.kind))
    }

    async fn judge(
        &self,
        login: &HeaderMap,
        calls: &[ToolCall],
        request: &Value,
    ) -> Result<std::collections::BTreeMap<String, safeguard::Verdict>, Failed> {
        let model = self.model(login).await?;
        let messages = request
            .get("messages")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let context = request.pointer("/safeguards/0/classifier_context");
        let mut body =
            safeguard::check_request(&model, calls, &safeguard::transcript(&messages), context);
        // The check is the session's Claude Code checking its own helper's calls: its system
        // prompt opens as Claude Code's does, which a subscription login requires.
        if let Some(system) = body.get_mut("system").and_then(Value::as_array_mut) {
            system.insert(0, json!({ "type": "text", "text": CLAUDE_CODE }));
        }
        let sent = self
            .client
            .post(format!("{}/v1/messages", self.base))
            .headers(Self::headers(login))
            .json(&body)
            .timeout(Duration::from_secs(safeguard::TIMEOUT_SECS))
            .send()
            .await;
        let reply = match sent {
            Ok(reply) => reply,
            Err(error) if error.is_timeout() => {
                return Err(Failed::new(Unavailable::Timeout, sent_error(&error)));
            }
            Err(error) => return Err(Failed::error(sent_error(&error))),
        };
        let status = reply.status().as_u16();
        let reply: Value = reply.json().await.unwrap_or(Value::Null);
        match status {
            200..=299 => {}
            413 => {
                return Err(Failed::new(
                    Unavailable::InputTooLong,
                    answered(status, &reply),
                ));
            }
            _ => return Err(Failed::answer(Unavailable::Error, status, &reply, "")),
        }
        if reply.is_null() {
            return Err(Failed::error(format!(
                "{status} with a body that is not JSON"
            )));
        }
        if reply.get("stop_reason").and_then(Value::as_str) == Some("refusal") {
            return Err(Failed::new(
                Unavailable::Refused,
                "the check model refused".to_owned(),
            ));
        }
        safeguard::verdicts_in(&reply)
            .ok_or_else(|| Failed::error("an answer with no verdicts in it".to_owned()))
    }
}

/// The end of one server-sent event (a blank line), `\n\n` or `\r\n\r\n`.
fn event_end(buffer: &[u8]) -> Option<usize> {
    let lf = buffer.windows(2).position(|w| w == b"\n\n").map(|i| i + 2);
    let crlf = buffer
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|i| i + 4);
    match (lf, crlf) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

/// An event's `data:` as JSON, if it has one.
fn data_of(event: &[u8]) -> Option<Value> {
    let text = std::str::from_utf8(event).ok()?;
    let data: Vec<&str> = text
        .lines()
        .filter_map(|line| line.trim_end_matches('\r').strip_prefix("data:"))
        .map(|d| d.strip_prefix(' ').unwrap_or(d))
        .collect();
    serde_json::from_str(&data.join("\n")).ok()
}

/// A helper's stream with the command check folded in: every event passes on
/// as it came, except the final `message_delta`, which is held until the
/// verdicts are in and then carries them. Bytes after it pass as they came.
pub fn checked_stream<S, E>(
    upstream: S,
    checker: std::sync::Arc<Checker>,
    logins: CheckLogins,
    request: std::sync::Arc<Value>,
) -> impl Stream<Item = std::io::Result<Bytes>>
where
    S: Stream<Item = Result<Bytes, E>> + Send + 'static,
    E: std::fmt::Display + Send + 'static,
{
    let (tx, rx) = mpsc::channel::<std::io::Result<Bytes>>(32);
    tokio::spawn(async move {
        let mut upstream = Box::pin(upstream);
        let mut buffer = BytesMut::new();
        let mut calls = StreamCalls::default();
        let mut released = false;
        while let Some(chunk) = upstream.next().await {
            let chunk = match chunk {
                Ok(chunk) => chunk,
                Err(error) => {
                    let _ = tx.send(Err(std::io::Error::other(error.to_string()))).await;
                    return;
                }
            };
            if released {
                // The verdict is out: the rest passes as it came.
                if tx.send(Ok(chunk)).await.is_err() {
                    return;
                }
                continue;
            }
            buffer.extend_from_slice(&chunk);
            while let Some(end) = event_end(&buffer) {
                let event = buffer.split_to(end).freeze();
                let data = data_of(&event);
                let out = match data {
                    Some(mut delta)
                        if delta.get("type").and_then(Value::as_str) == Some("message_delta") =>
                    {
                        let results = checker.check(&logins, &calls.calls(), &request).await;
                        safeguard::inject(&mut delta, results);
                        released = true;
                        Bytes::from(format!("event: message_delta\ndata: {delta}\n\n"))
                    }
                    Some(other) => {
                        calls.read(&other);
                        event
                    }
                    None => event,
                };
                if tx.send(Ok(out)).await.is_err() {
                    return;
                }
                if released {
                    break;
                }
            }
            if released && !buffer.is_empty() {
                let rest = buffer.split().freeze();
                if tx.send(Ok(rest)).await.is_err() {
                    return;
                }
            }
        }
        if !buffer.is_empty() {
            let _ = tx.send(Ok(buffer.freeze())).await;
        }
    });
    futures_util::stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|item| (item, rx))
    })
}

/// For a whole reply from a helper: the reply with its verdicts at the top level.
pub async fn checked_whole(
    reply: &[u8],
    checker: &Checker,
    logins: &CheckLogins,
    request: &Value,
) -> Option<Vec<u8>> {
    let mut message: Value = serde_json::from_slice(reply).ok()?;
    if message.get("type").and_then(Value::as_str) != Some("message") {
        return None;
    }
    let calls = safeguard::calls_in_message(&message);
    let results = checker.check(logins, &calls, request).await;
    safeguard::inject(&mut message, results);
    Some(json!(message).to_string().into_bytes())
}
