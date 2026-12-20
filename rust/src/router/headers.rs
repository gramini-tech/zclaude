//! Header rules in both directions (Node's router/headers.js, port spec 2.6
//! and 3.1). Requests: hop-by-hop, rewritten and `x-zclaude-*` headers go,
//! everything else passes verbatim, then the router's own are set. Responses:
//! hop-by-hop, `content-encoding` and `content-length` go, the router's
//! `x-zclaude-*` are added; `retry-after` and the ratelimit block pass through.

use http::{HeaderMap, HeaderName, HeaderValue};

const HOP_BY_HOP: [&str; 9] = [
    "connection",
    "keep-alive",
    "proxy-authenticate",
    "proxy-authorization",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
    "host",
];
const REWRITTEN: [&str; 7] = [
    "authorization",
    "x-api-key",
    "anthropic-beta",
    "anthropic-version",
    "accept-encoding",
    "content-length",
    "content-type",
];
pub const ANTHROPIC_VERSION: &str = "2023-06-01";

/// Where a request is going, as far as headers care.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Credential<'a> {
    /// The session's own login: the client's `authorization` and `x-api-key`, as sent.
    Session,
    /// A login zclaude read: `authorization: Bearer <token>`.
    Bearer(&'a str),
    /// An endpoint with no key.
    None,
}

/// All values of one request header joined as Node joins repeated headers.
fn joined(incoming: &HeaderMap, name: &str) -> Option<String> {
    let values: Vec<&str> = incoming
        .get_all(name)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .collect();
    (!values.is_empty()).then(|| values.join(if name == "cookie" { "; " } else { ", " }))
}

/// Node's `upstreamHeaders`: the headers a request goes upstream with.
#[must_use]
pub fn upstream(
    incoming: &HeaderMap,
    credential: Credential<'_>,
    betas: &[String],
    body_bytes: usize,
) -> HeaderMap {
    let mut out = HeaderMap::new();
    let mut names: Vec<&HeaderName> = incoming.keys().collect();
    names.dedup();
    for name in names {
        let key = name.as_str();
        if HOP_BY_HOP.contains(&key) || REWRITTEN.contains(&key) || key.starts_with("x-zclaude-") {
            continue;
        }
        if let Some(value) = joined(incoming, key).and_then(|v| HeaderValue::from_str(&v).ok()) {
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
        Credential::Bearer(token) => {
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

/// The `anthropic-beta` values a request carried: comma-separated, possibly
/// on repeated lines, trimmed, empties dropped, in order (classify.js `parseBetas`).
#[must_use]
pub fn betas(incoming: &HeaderMap) -> Vec<String> {
    incoming
        .get_all("anthropic-beta")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .map(str::trim)
        .filter(|b| !b.is_empty())
        .map(str::to_owned)
        .collect()
}

/// What the response says about who answered.
#[derive(Debug, Clone)]
pub struct Answered<'a> {
    /// `x-zclaude-target`: `<target>` or `<target>/<via>`.
    pub target: String,
    pub klass: &'a str,
    pub model: &'a str,
    pub attempt: usize,
}

/// Node's `downstreamHeaders`: the upstream's headers, minus what no longer
/// holds once the router relays the body, plus the router's own.
#[must_use]
pub fn downstream(upstream: &HeaderMap, answered: &Answered<'_>) -> HeaderMap {
    let mut out = HeaderMap::new();
    for (name, value) in upstream {
        let key = name.as_str();
        if HOP_BY_HOP.contains(&key) || key == "content-encoding" || key == "content-length" {
            continue;
        }
        out.append(name.clone(), value.clone());
    }
    let mut set = |name: &'static str, value: &str| {
        if let Ok(value) = HeaderValue::from_str(value) {
            out.insert(HeaderName::from_static(name), value);
        }
    };
    set("x-zclaude-target", &answered.target);
    set("x-zclaude-class", answered.klass);
    set("x-zclaude-model", answered.model);
    set("x-zclaude-attempt", &answered.attempt.to_string());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let betas = betas(&incoming);
        assert_eq!(betas, ["a", "b", "c"]);
        let out = upstream(&incoming, Credential::Session, &betas, 42);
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
        let out = upstream(&incoming, Credential::Bearer("oat-roomy"), &[], 0);
        assert_eq!(out.get("authorization").unwrap(), "Bearer oat-roomy");
        assert!(out.get("x-api-key").is_none());
        assert!(
            upstream(&incoming, Credential::None, &[], 0)
                .get("authorization")
                .is_none()
        );
    }

    #[test]
    fn relays_the_response_headers_with_the_routers_own() {
        let upstream_headers = map(&[
            ("content-type", "text/event-stream"),
            ("content-encoding", "gzip"),
            ("content-length", "10"),
            ("transfer-encoding", "chunked"),
            ("retry-after", "3"),
            ("anthropic-ratelimit-unified-5h-utilization", "0.42"),
        ]);
        let answered = Answered {
            target: "session/own login".into(),
            klass: "opus",
            model: "claude-opus-5",
            attempt: 1,
        };
        let out = downstream(&upstream_headers, &answered);
        assert!(out.get("content-encoding").is_none() && out.get("content-length").is_none());
        assert!(out.get("transfer-encoding").is_none());
        assert_eq!(out.get("retry-after").unwrap(), "3");
        assert_eq!(
            out.get("anthropic-ratelimit-unified-5h-utilization")
                .unwrap(),
            "0.42"
        );
        assert_eq!(out.get("x-zclaude-target").unwrap(), "session/own login");
        assert_eq!(out.get("x-zclaude-attempt").unwrap(), "1");
    }
}
