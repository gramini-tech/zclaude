//! The headers a reply goes back to the client with (Node's router/headers.js `downstreamHeaders`,
//! port spec 3.1): hop-by-hop, `content-encoding` and `content-length` go, the router's
//! `x-cdeck-*` are added; `retry-after` and the ratelimit block pass through. The request side
//! belongs to the drivers (`providers::wire`).

use http::{HeaderMap, HeaderName, HeaderValue};

use crate::model::tiers::Tier;
use crate::providers::{ALWAYS_DROPPED, Limits};

/// What the response says about who answered.
#[derive(Debug, Clone)]
pub struct Answered<'a> {
    /// `x-cdeck-target`: `<target>` or `<target>/<via>`.
    pub target: String,
    pub tier: Tier,
    pub model: &'a str,
    pub attempt: usize,
    pub limits: Limits,
}

/// Node's `downstreamHeaders`: the upstream's headers, minus what no longer
/// holds once the router relays the body, plus the router's own.
#[must_use]
pub fn downstream(upstream: &HeaderMap, answered: &Answered<'_>) -> HeaderMap {
    let mut out = HeaderMap::new();
    for (name, value) in upstream {
        let key = name.as_str();
        if ALWAYS_DROPPED.contains(&key) || key == "content-encoding" || key == "content-length" {
            continue;
        }
        out.append(name.clone(), value.clone());
    }
    let mut set = |name: &'static str, value: &str| {
        if let Ok(value) = HeaderValue::from_str(value) {
            out.insert(HeaderName::from_static(name), value);
        }
    };
    set("x-cdeck-target", &answered.target);
    set("x-cdeck-tier", answered.tier.as_str());
    set("x-cdeck-model", answered.model);
    set("x-cdeck-attempt", &answered.attempt.to_string());
    let limits = [
        ("x-cdeck-window", answered.limits.window),
        ("x-cdeck-output", answered.limits.output),
    ];
    for (name, limit) in limits {
        if let Some(limit) = limit {
            set(name, &limit.to_string());
        }
    }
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
            tier: Tier::T2,
            model: "claude-opus-5",
            attempt: 1,
            limits: Limits {
                window: Some(200_000),
                output: None,
            },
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
        assert_eq!(out.get("x-cdeck-target").unwrap(), "session/own login");
        assert_eq!(out.get("x-cdeck-attempt").unwrap(), "1");
    }
}
