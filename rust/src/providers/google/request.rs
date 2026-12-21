//! The upstream request for one call: Anthropic Messages in, Gemini `generateContent` out.
//!
//! - URL `https://generativelanguage.googleapis.com/v1beta/models/{model}:streamGenerateContent?alt=sse`
//!   when the client asked to stream, `:generateContent` otherwise. The key is never in the URL
//!   (a query string lands in logs and proxies); it is the `x-goog-api-key` header.
//! - Headers: the client's `content-type` and `accept` are the only ones that pass the policy,
//!   and both are then set by the driver; Claude Code's identity headers (`user-agent`,
//!   `x-app`, `x-stainless-*`, `anthropic-*`) are dropped and the driver sends its own agent.
//! - Body: the Gemini translator's. Its session key is Claude Code's session id header when
//!   present, else the account, so one Claude Code session keeps one signature store.

use bytes::Bytes;
use http::header::{ACCEPT, ACCEPT_ENCODING, CONTENT_LENGTH, CONTENT_TYPE, USER_AGENT};
use http::{HeaderName, HeaderValue};

use super::{API_BASE, KEY_HEADER};
use crate::providers::{
    Credential, HeaderPolicy, Outbound, Translator, Unsupported, Upstream, filtered,
};

/// Claude Code's session id, the one header the driver reads before dropping it.
const SESSION_HEADER: &str = "x-claude-code-session-id";

/// The agent the driver announces. Its own, never Claude Code's.
fn user_agent() -> String {
    format!("zclaude/{} (gemini-driver)", env!("CARGO_PKG_VERSION"))
}

/// A model id as one path segment: `models/` removed, nothing but the characters Gemini ids use.
fn model_segment(model: &str) -> Result<&str, Unsupported> {
    let id = model.trim().trim_start_matches("models/");
    if !id.is_empty()
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
    {
        Ok(id)
    } else {
        Err(Unsupported(format!("\"{model}\" is not a Gemini model id")))
    }
}

pub fn prepare(
    policy: HeaderPolicy,
    translator: &dyn Translator,
    out: &Outbound<'_>,
) -> Result<Upstream, Unsupported> {
    let Credential::Secret(key) = out.credential else {
        return Err(Unsupported(format!("{} has no Google key", out.account)));
    };
    let Some(body) = out.body else {
        return Err(Unsupported(
            "the request body is not JSON, which Gemini cannot take".to_owned(),
        ));
    };
    let model = model_segment(out.model)?;
    let session = out
        .headers
        .get(SESSION_HEADER)
        .and_then(|v| v.to_str().ok())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(out.account);
    let stream = body.get("stream").and_then(serde_json::Value::as_bool) == Some(true);
    let translated = translator.request(body, model, session)?;
    let payload = Bytes::from(translated.to_string());

    let base = out.endpoint.unwrap_or(API_BASE).trim_end_matches('/');
    let url = if stream {
        format!("{base}/v1beta/models/{model}:streamGenerateContent?alt=sse")
    } else {
        format!("{base}/v1beta/models/{model}:generateContent")
    };

    let mut headers = filtered(policy, out.headers);
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    headers.insert(
        ACCEPT,
        HeaderValue::from_static(if stream {
            "text/event-stream"
        } else {
            "application/json"
        }),
    );
    headers.insert(ACCEPT_ENCODING, HeaderValue::from_static("identity"));
    headers.insert(CONTENT_LENGTH, HeaderValue::from(payload.len()));
    if let Ok(agent) = HeaderValue::from_str(&user_agent()) {
        headers.insert(USER_AGENT, agent);
    }
    let mut secret = HeaderValue::from_str(key).map_err(|_| {
        Unsupported(format!(
            "{}'s Google key is not a valid header value",
            out.account
        ))
    })?;
    secret.set_sensitive(true);
    headers.insert(HeaderName::from_static(KEY_HEADER), secret);
    // The profile's own extra headers, already past the deny-list; none may replace one set above.
    for (name, value) in out.extra_headers {
        if let (Ok(name), Ok(value)) = (
            HeaderName::from_bytes(name.as_bytes()),
            HeaderValue::from_str(value),
        ) && !headers.contains_key(&name)
        {
            headers.insert(name, value);
        }
    }
    Ok(Upstream {
        method: http::Method::POST,
        url,
        headers,
        body: payload,
        translated: true,
    })
}
