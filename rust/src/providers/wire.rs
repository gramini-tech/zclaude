//! What every driver that speaks Anthropic's Messages API on the wire shares: the headers a
//! request goes upstream with, the betas a client sent, and the `retry-after` clock.

use http::{HeaderMap, HeaderName, HeaderValue};

use super::{Credential, HeaderPolicy, filtered};
use crate::model::js;

pub const ANTHROPIC_VERSION: &str = "2023-06-01";

/// The agent a driver that drops the client's identity headers announces itself as: the
/// router, never Claude Code (no version, so a release does not re-record the goldens).
/// The first system block of Claude Code's request (its attribution, `cc_version=...`):
/// Anthropic strips it when it arrives unchanged in first place; every other upstream would read
/// it as prompt text, so their drivers and translators remove it.
pub const BILLING_PREFIX: &str = "x-anthropic-billing-header:";

pub const USER_AGENT: &str = "zclaude-router";

/// Headers the router sets itself, so a client's never goes through.
const REWRITTEN: [&str; 7] = [
    "authorization",
    "x-api-key",
    "anthropic-beta",
    "anthropic-version",
    "accept-encoding",
    "content-length",
    "content-type",
];

/// All values of one request header joined as Node joins repeated headers.
fn joined(incoming: &HeaderMap, name: &str) -> Option<String> {
    let values: Vec<&str> = incoming
        .get_all(name)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .collect();
    (!values.is_empty()).then(|| values.join(if name == "cookie" { "; " } else { ", " }))
}

/// The headers a Messages request goes upstream with: the client's that `policy` lets through
/// (hop-by-hop, the router's own and the ones set below removed), then the credential, the API
/// version, JSON, no compression, and the betas when there are any.
///
/// A session's credential is the client's own `authorization` and `x-api-key`; a secret is
/// sent as a bearer token; no credential sends none.
#[must_use]
pub fn upstream_headers(
    policy: HeaderPolicy,
    incoming: &HeaderMap,
    credential: &Credential,
    betas: &[String],
    body_bytes: usize,
) -> HeaderMap {
    let kept = filtered(policy, incoming);
    let mut out = HeaderMap::new();
    let mut names: Vec<&HeaderName> = kept.keys().collect();
    names.dedup();
    for name in names {
        let key = name.as_str();
        if REWRITTEN.contains(&key) {
            continue;
        }
        if let Some(value) = joined(&kept, key).and_then(|v| HeaderValue::from_str(&v).ok()) {
            out.insert(name.clone(), value);
        }
    }
    match credential {
        Credential::Session => {
            for name in ["authorization", "x-api-key"] {
                if let Some(value) = incoming.get(name).filter(|v| !v.is_empty()) {
                    out.insert(HeaderName::from_static(name), value.clone());
                }
            }
        }
        Credential::Secret(token) => {
            if let Ok(value) = HeaderValue::from_str(&format!("Bearer {token}")) {
                out.insert(http::header::AUTHORIZATION, value);
            }
        }
        Credential::None => {}
    }
    out.insert(
        HeaderName::from_static("anthropic-version"),
        HeaderValue::from_static(ANTHROPIC_VERSION),
    );
    out.insert(
        http::header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    out.insert(http::header::CONTENT_LENGTH, HeaderValue::from(body_bytes));
    out.insert(
        http::header::ACCEPT_ENCODING,
        HeaderValue::from_static("identity"),
    );
    if !betas.is_empty()
        && let Ok(value) = HeaderValue::from_str(&betas.join(","))
    {
        out.insert(HeaderName::from_static("anthropic-beta"), value);
    }
    out
}

/// The `anthropic-beta` values a request carried: comma lists over repeated headers,
/// trimmed, first occurrence kept.
#[must_use]
pub fn client_betas(headers: &HeaderMap) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for beta in headers
        .get_all("anthropic-beta")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .map(str::trim)
        .filter(|b| !b.is_empty())
    {
        if !out.iter().any(|b| b == beta) {
            out.push(beta.to_owned());
        }
    }
    out
}

/// `retry-after` in milliseconds: seconds, or an HTTP date (Node's `retryAfterMs`).
#[must_use]
pub fn retry_after_ms(headers: &HeaderMap, now_ms: f64) -> Option<u64> {
    let raw = headers
        .get("retry-after")
        .and_then(|v| v.to_str().ok())
        .filter(|r| !r.is_empty())?;
    if let Some(seconds) = js::number(&serde_json::Value::String(raw.trim().to_owned()))
        .filter(|s| s.is_finite() && *s >= 0.0)
    {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        return Some((seconds * 1000.0).round() as u64);
    }
    let at = httpdate::parse_http_date(raw).ok()?;
    let at_ms = at.duration_since(std::time::UNIX_EPOCH).ok()?.as_millis();
    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss
    )]
    Some((at_ms as f64 - now_ms).max(0.0) as u64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::HeaderPolicy;

    fn map(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut out = HeaderMap::new();
        for (k, v) in pairs {
            out.append(
                HeaderName::from_bytes(k.as_bytes()).unwrap(),
                HeaderValue::from_str(v).unwrap(),
            );
        }
        out
    }

    #[test]
    fn passes_the_session_login_through_and_sets_only_its_own() {
        let incoming = map(&[
            ("host", "127.0.0.1:34317"),
            ("connection", "keep-alive"),
            ("authorization", "Bearer client-token"),
            ("x-api-key", "client-key"),
            ("anthropic-version", "1999-01-01"),
            ("accept-encoding", "gzip"),
            ("content-type", "text/plain"),
            ("x-zclaude-token", "zcr_secret"),
            ("x-zclaude-profile", "gramini"),
            ("x-claude-code-session-id", "s-1"),
            ("user-agent", "claude-cli/2.1"),
            ("anthropic-beta", "a, b"),
            ("anthropic-beta", "c"),
        ]);
        let betas = client_betas(&incoming);
        assert_eq!(betas, ["a", "b", "c"]);
        let out = upstream_headers(
            HeaderPolicy::Passthrough,
            &incoming,
            &Credential::Session,
            &betas,
            42,
        );
        let get = |k: &str| out.get(k).map(|v| v.to_str().unwrap().to_owned());
        assert_eq!(get("authorization").as_deref(), Some("Bearer client-token"));
        assert_eq!(get("x-api-key").as_deref(), Some("client-key"));
        assert_eq!(get("anthropic-version").as_deref(), Some(ANTHROPIC_VERSION));
        assert_eq!(get("accept-encoding").as_deref(), Some("identity"));
        assert_eq!(get("content-type").as_deref(), Some("application/json"));
        assert_eq!(get("content-length").as_deref(), Some("42"));
        assert_eq!(get("anthropic-beta").as_deref(), Some("a,b,c"));
        assert_eq!(get("x-claude-code-session-id").as_deref(), Some("s-1"));
        assert_eq!(get("user-agent").as_deref(), Some("claude-cli/2.1"));
        for gone in ["host", "connection", "x-zclaude-token", "x-zclaude-profile"] {
            assert!(out.get(gone).is_none(), "{gone} must not go upstream");
        }
    }

    #[test]
    fn sends_a_read_login_as_bearer_and_never_the_clients_key() {
        let incoming = map(&[("authorization", "Bearer client"), ("x-api-key", "k")]);
        let out = upstream_headers(
            HeaderPolicy::Passthrough,
            &incoming,
            &Credential::Secret("oat-roomy".into()),
            &[],
            0,
        );
        assert_eq!(out.get("authorization").unwrap(), "Bearer oat-roomy");
        assert!(out.get("x-api-key").is_none());
        assert!(
            upstream_headers(
                HeaderPolicy::Passthrough,
                &incoming,
                &Credential::None,
                &[],
                0
            )
            .get("authorization")
            .is_none()
        );
    }
}
