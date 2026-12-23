//! What a provider that speaks `OpenAI` Chat Completions shares (`OpenAI`, xAI): the request
//! built from an Anthropic Messages one, the headers it goes with, the verdicts every such
//! upstream earns the same way, the model listing and the billing a metered key has. The
//! drivers differ only in their endpoint, their error vocabulary and the quota headers they
//! send.

use crate::providers::body::Body;
use bytes::Bytes;
use http::{HeaderMap, HeaderName, HeaderValue, Method};
use serde_json::{Map, Value, json};

use super::translate::openai_chat::OpenAiChat;
use super::wire::{self, retry_after_ms};
use super::{
    Billing, Credential, HeaderPolicy, ModelEntry, Outbound, Penalty, PenaltyScope, Reply,
    Translator, Unsupported, Upstream, Verdict, catalog, filtered,
};

/// The client headers a chat provider receives: its content type and what it accepts.
pub const ALLOWED_HEADERS: &[&str] = &["accept", "content-type"];

/// Sits out for an hour: a key that was refused.
const REFUSED_MS: u64 = 3_600_000;

/// The upstream request for one Messages call: translated to Chat Completions, sent to
/// `{base}/chat/completions` with the key as a bearer, the router as its own agent and
/// the headers the profile declares.
///
/// # Errors
///
/// The body is not JSON, the call is not a Messages call, the account holds no key, the
/// endpoint is the Responses API (no translator yet), or the translator cannot express
/// the request.
pub fn prepare(
    out: &Outbound<'_>,
    default_base: &str,
    policy: HeaderPolicy,
) -> Result<Upstream, Unsupported> {
    let path = out.path_and_query.split('?').next().unwrap_or_default();
    if path != "/v1/messages" {
        return Err(Unsupported(format!(
            "{path} has no Chat Completions equivalent; only /v1/messages is translated"
        )));
    }
    let Some(parsed) = out.body.and_then(Body::tree) else {
        return Err(Unsupported("the request body is not JSON".into()));
    };
    let Credential::Secret(key) = out.credential else {
        return Err(Unsupported(format!("{} holds no API key", out.account)));
    };
    let base = out.endpoint.unwrap_or(default_base).trim_end_matches('/');
    if base.ends_with("/responses") {
        return Err(Unsupported(
            "the Responses API has no translator yet; only Chat Completions is built".into(),
        ));
    }
    let session = crate::providers::session_key(out.headers, out.account);
    let translated = OpenAiChat.request(parsed, out.model, session)?;
    let stream = parsed.get("stream").and_then(Value::as_bool) == Some(true);
    let mut body = Map::new();
    body.insert("model".into(), out.model.into());
    for (name, value) in translated.as_object().cloned().unwrap_or_default() {
        // `max_tokens` is deprecated for `max_completion_tokens` (xAI) and refused by the
        // reasoning models (`OpenAI`).
        let name = if name == "max_tokens" {
            "max_completion_tokens".to_owned()
        } else {
            name
        };
        body.insert(name, value);
    }
    if stream {
        body.insert("stream".into(), true.into());
        body.insert("stream_options".into(), json!({"include_usage": true}));
    }
    let body = Bytes::from(Value::Object(body).to_string());

    let mut headers = filtered(policy, out.headers);
    headers.insert(
        http::header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    if !headers.contains_key(http::header::ACCEPT) || stream {
        headers.insert(
            http::header::ACCEPT,
            HeaderValue::from_static(if stream {
                "text/event-stream"
            } else {
                "application/json"
            }),
        );
    }
    headers.insert(
        http::header::ACCEPT_ENCODING,
        HeaderValue::from_static("identity"),
    );
    headers.insert(
        http::header::USER_AGENT,
        HeaderValue::from_static(wire::USER_AGENT),
    );
    headers.insert(http::header::CONTENT_LENGTH, HeaderValue::from(body.len()));
    if let Ok(value) = HeaderValue::from_str(&format!("Bearer {key}")) {
        headers.insert(http::header::AUTHORIZATION, value);
    }
    for (name, value) in out.extra_headers {
        if let (Ok(name), Ok(value)) = (
            HeaderName::from_bytes(name.as_bytes()),
            HeaderValue::from_str(value),
        ) {
            headers.insert(name, value);
        }
    }
    Ok(Upstream {
        method: Method::POST,
        url: format!("{base}/chat/completions"),
        headers,
        body,
        translated: true,
    })
}

/// What an error body says: its `code` (else its `type`) and its message, both lowercased.
#[must_use]
pub fn error_words(body: Option<&[u8]>) -> (String, String) {
    let parsed: Value = body
        .and_then(|b| serde_json::from_slice(b).ok())
        .unwrap_or(Value::Null);
    let error = parsed.get("error").unwrap_or(&parsed);
    let text = |field: &str| match error.get(field) {
        Some(Value::String(t)) => t.to_lowercase(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    };
    let code = Some(text("code")).filter(|c| !c.is_empty());
    let message = match error {
        Value::String(t) => t.to_lowercase(),
        _ => text("message"),
    };
    (code.unwrap_or_else(|| text("type")), message)
}

pub fn next(why: impl Into<String>) -> Verdict {
    Verdict::Next {
        penalty: None,
        why: why.into(),
    }
}

/// The account sits out for `for_ms`.
pub fn sits_out(for_ms: u64, why: impl Into<String>) -> Verdict {
    let why = why.into();
    Verdict::Next {
        penalty: Some(Penalty {
            scope: PenaltyScope::Account,
            for_ms: Some(for_ms),
            why: why.clone(),
        }),
        why,
    }
}

/// Every verdict that does not depend on a provider's own words for a throttle: `None` is a
/// 429, left to the driver.
#[must_use]
pub fn common(reply: &Reply<'_>) -> Option<Verdict> {
    let first = reply.attempts < 1;
    if let Some(error) = reply.error {
        return Some(if first {
            Verdict::RetrySame { after_ms: 250 }
        } else {
            sits_out(60_000, format!("could not be reached ({error})"))
        });
    }
    let status = reply.status;
    Some(match status {
        200..=299 => Verdict::Serve,
        401 => sits_out(REFUSED_MS, "the key was refused (401)"),
        403 => sits_out(REFUSED_MS / 6, "the key is not allowed this call (403)"),
        404 => next("the model or endpoint is not there (404)"),
        429 => return None,
        500 | 502 | 503 | 504 => {
            if first {
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let jitter = (reply.jitter * 500.0).round() as u64;
                Verdict::RetrySame {
                    after_ms: 250 + jitter,
                }
            } else {
                next(format!("upstream returned {status}"))
            }
        }
        _ => Verdict::Surface,
    })
}

/// A burst of throttling, paced on the same key: the upstream's `retry-after` (a second
/// without one) up to the burst's attempts, then the account sits out a minute. A wait past the
/// quota threshold is a spent limit instead.
#[must_use]
pub fn paced(reply: &Reply<'_>, why: &str) -> Verdict {
    let wait = retry_after_ms(reply.headers, reply.now_ms);
    #[allow(clippy::cast_precision_loss)]
    if let Some(ms) = wait.filter(|ms| *ms as f64 > reply.burst.quota_threshold_ms) {
        return sits_out(
            ms.min(super::COOLDOWN_CAP_MS),
            format!("{why}: retry-after is {ms} ms"),
        );
    }
    if reply.attempts < reply.burst.max_attempts {
        #[allow(
            clippy::cast_precision_loss,
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss
        )]
        let after_ms = (wait.unwrap_or(1000) as f64).min(reply.burst.max_wait_ms) as u64;
        return Verdict::RetrySame { after_ms };
    }
    sits_out(60_000, format!("still throttled after pacing ({why})"))
}

/// A key the owner pays per token: the daily budget the profile declares (`dailyBudgetUsd`).
/// Without one the budget is zero, so ranking never spends the key.
#[must_use]
pub fn metered(declared: &Value) -> Billing {
    Billing::Metered {
        daily_budget_usd: declared
            .get("dailyBudgetUsd")
            .and_then(Value::as_f64)
            .filter(|n| n.is_finite() && *n >= 0.0)
            .unwrap_or(0.0),
    }
}

/// Ids a chat model listing holds that no Messages call can use.
const NOT_CHAT: [&str; 10] = [
    "embedding",
    "whisper",
    "tts",
    "dall-e",
    "moderation",
    "transcribe",
    "image",
    "audio",
    "realtime",
    "davinci",
];

/// Every chat model the key can use, newest first, tiers from the table (a model the table
/// does not know has none and is offered to nothing).
///
/// # Errors
///
/// The call failed, or the list held nothing usable.
pub fn list_models(url: &str, credential: &Credential) -> Result<Vec<ModelEntry>, String> {
    let Credential::Secret(key) = credential else {
        return Err("no API key is stored".into());
    };
    let listing = catalog::get_json(url, &[("Authorization", format!("Bearer {key}"))])?;
    let mut models: Vec<ModelEntry> = catalog::rows(&listing)
        .iter()
        .filter_map(|row| {
            let id = row.get("id")?.as_str().filter(|i| !i.is_empty())?;
            if NOT_CHAT.iter().any(|w| id.contains(w)) {
                return None;
            }
            let released = row
                .get("created")
                .and_then(Value::as_i64)
                .and_then(|s| chrono::DateTime::from_timestamp(s, 0))
                .map(|t| t.format("%Y-%m-%dT%H:%M:%SZ").to_string());
            Some(ModelEntry {
                released_at: released,
                ..catalog::entry(id, Some(id.to_owned()))
            })
        })
        .collect();
    if models.is_empty() {
        return Err("the models endpoint returned nothing usable".into());
    }
    catalog::order(&mut models);
    Ok(models)
}

/// A header's text.
#[must_use]
pub fn text<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|v| !v.is_empty())
}

#[cfg(test)]
pub mod testkit {
    //! A request prepared by a driver, delivered to a local server that records it.

    use bytes::Bytes;
    use http::{HeaderMap, Method};
    use serde_json::Value;

    use crate::model::testkit::{Answer, Seen, http_server};
    use crate::providers::golden::header_map;
    use crate::providers::{Credential, Driver, Outbound, Upstream};

    /// The headers Claude Code sends, identity included.
    pub fn claude_code_headers() -> HeaderMap {
        header_map(&[
            ("host", "127.0.0.1:34317"),
            ("connection", "keep-alive"),
            ("authorization", "Bearer zcr_router_token"),
            ("x-api-key", "client-key"),
            ("anthropic-version", "1999-01-01"),
            ("accept-encoding", "gzip, br"),
            ("content-type", "application/json; charset=utf-8"),
            ("x-zclaude-profile", "gramini"),
            ("x-claude-code-session-id", "s-1"),
            ("user-agent", "claude-cli/2.1.0 (external, cli)"),
            ("x-app", "cli"),
            ("x-stainless-os", "MacOS"),
            ("anthropic-dangerous-direct-browser-access", "true"),
            ("anthropic-beta", "claude-code-20250219, oauth-2025-04-20"),
            ("accept", "application/json"),
        ])
    }

    /// `driver` prepares `body` for `model` on the key `secret`, and the request is delivered.
    pub fn prepared(
        driver: &dyn Driver,
        body: &Value,
        model: &str,
        extra: &[(String, String)],
    ) -> Result<Upstream, crate::providers::Unsupported> {
        let headers = claude_code_headers();
        let raw = Bytes::from(body.to_string());
        driver.prepare(&Outbound {
            method: &Method::POST,
            path_and_query: "/v1/messages?beta=true",
            headers: &headers,
            body: Some(&crate::providers::body::Body::from(body)),
            raw_body: &raw,
            account: "roomy",
            endpoint: None,
            model,
            one_million: false,
            credential: &Credential::Secret("sk-test-key".into()),
            extra_headers: extra,
        })
    }

    /// What a server saw of a prepared request, the transport's own headers left out.
    pub struct Received {
        pub seen: Seen,
        pub headers: Vec<(String, String)>,
        pub body: Value,
    }

    /// Sends `up` (its URL's origin replaced by a local server's) and returns what arrived.
    pub fn deliver(up: &Upstream) -> Received {
        let (base, log) = http_server(|_| Answer::ok(&serde_json::json!({})));
        let path = up.url.split_once("://").map_or("", |(_, rest)| rest);
        let path = path.find('/').map_or("", |at| &path[at..]);
        let mut request = reqwest::blocking::Client::new()
            .request(up.method.clone(), format!("{base}{path}"))
            .body(up.body.clone());
        for (name, value) in &up.headers {
            if name != http::header::CONTENT_LENGTH {
                request = request.header(name, value);
            }
        }
        request.send().unwrap();
        let seen = log.lock().unwrap().remove(0);
        let mut headers: Vec<(String, String)> = seen
            .headers
            .iter()
            .filter(|(k, _)| {
                !k.eq_ignore_ascii_case("host") && !k.eq_ignore_ascii_case("content-length")
            })
            .map(|(k, v)| (k.to_ascii_lowercase(), v.clone()))
            .collect();
        headers.sort();
        let body = serde_json::from_str(&seen.body).unwrap_or(Value::Null);
        Received {
            seen,
            headers,
            body,
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::model::testkit::{Answer, http_server};
    use crate::model::tiers::Tier;

    #[test]
    fn the_catalogue_asks_with_the_key_and_tiers_each_chat_model_from_the_table() {
        let (base, log) = http_server(|_| {
            Answer::ok(&json!({"object": "list", "data": [
                {"id": "gpt-6.2-sol", "created": 1_797_000_000},
                {"id": "gpt-6-luna", "created": 1_790_000_000},
                {"id": "text-embedding-4", "created": 1},
                {"id": "gpt-next-unknown", "created": 1_798_000_000}]}))
        });
        let models = list_models(
            &format!("{base}/v1/models"),
            &Credential::Secret("sk-k".into()),
        )
        .unwrap();
        let log = log.lock().unwrap();
        assert_eq!(log[0].path(), "/v1/models");
        assert_eq!(log[0].header("authorization"), Some("Bearer sk-k"));
        let ids: Vec<&str> = models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(
            ids,
            ["gpt-next-unknown", "gpt-6.2-sol", "gpt-6-luna"],
            "newest first, no embeddings"
        );
        let tier = |id: &str| models.iter().find(|m| m.id == id).unwrap().tier;
        assert_eq!(tier("gpt-6.2-sol"), Some(Tier::T3));
        assert_eq!(tier("gpt-6-luna"), Some(Tier::T5));
        assert_eq!(
            tier("gpt-next-unknown"),
            None,
            "unmeasured: offered to nothing"
        );
        assert!(list_models("http://x", &Credential::None).is_err());
    }
}
