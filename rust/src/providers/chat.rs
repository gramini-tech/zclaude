//! What the rows of the provider table share about a reply that is not an answer: the words of its
//! error, the verdicts every upstream earns the same way, and the pacing of a throttle.

use http::HeaderMap;
use serde_json::Value;

use super::wire::retry_after_ms;
use super::{Penalty, PenaltyScope, Reply, Verdict};

/// Sits out for an hour: a key that was refused.
const REFUSED_MS: u64 = 3_600_000;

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
    use crate::providers::{Access, Driver, Outbound, Upstream};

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
            ("x-cdeck-profile", "gramini"),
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
        let mut access = Access::secret("sk-test-key");
        access.headers = extra.to_vec();
        driver.prepare(&Outbound {
            method: &Method::POST,
            path_and_query: "/v1/messages?beta=true",
            headers: &headers,
            body: Some(&crate::providers::body::Body::from(body)),
            raw_body: &raw,
            account: "roomy",
            access: &access,
            model,
            one_million: false,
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
        let mut request = crate::model::testkit::waiting_client()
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
