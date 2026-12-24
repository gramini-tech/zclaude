//! The inputs of the wire and decision goldens (`goldens/providers/wire.json`,
//! `goldens/providers/decisions.json`), recorded from f23c5a1's router/headers.rs, attempt.rs,
//! helpers.rs and retry.rs before the port. The inputs live here, once; the golden files hold
//! the outputs the old code gave for them, and `golden_tests` holds the drivers to them.

use http::{HeaderMap, HeaderName, HeaderValue, Method};
use serde_json::{Value, json};

/// Which kind of target a wire case goes to.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Session,
    Account,
    Zai,
    Local,
}

pub struct WireCase {
    pub name: &'static str,
    pub kind: Kind,
    pub method: Method,
    pub path: &'static str,
    pub headers: Vec<(&'static str, &'static str)>,
    /// The body text as the client sent it.
    pub body: String,
    /// An account's pinned model (the route table's), else the request's own.
    pub pinned: Option<&'static str>,
    /// The model a Z.ai selector resolved to, or a local server's model.
    pub resolved: &'static str,
}

const BASE: &str = "http://anthropic.test";
const ZAI_BASE: &str = "https://api.z.ai/api/anthropic";
const LOCAL_BASE: &str = "http://local.test:8080/";
const TOKEN: &str = "oat-roomy";
const KEY: &str = "zai-key-1";

fn client_headers() -> Vec<(&'static str, &'static str)> {
    vec![
        ("host", "127.0.0.1:34317"),
        ("connection", "keep-alive"),
        ("authorization", "Bearer zcr_router_token"),
        ("x-api-key", "client-key"),
        ("anthropic-version", "1999-01-01"),
        ("accept-encoding", "gzip, br"),
        ("content-type", "application/json; charset=utf-8"),
        ("content-length", "999"),
        ("x-cdeck-token", "zcr_secret"),
        ("x-cdeck-profile", "gramini"),
        ("x-claude-code-session-id", "s-1"),
        ("user-agent", "claude-cli/2.1.0 (external, cli)"),
        ("x-app", "cli"),
        ("x-stainless-os", "MacOS"),
        ("anthropic-dangerous-direct-browser-access", "true"),
        (
            "anthropic-beta",
            "claude-code-20250219, interleaved-thinking-2025-05-14",
        ),
        ("anthropic-beta", "oauth-2025-04-20,claude-code-20250219"),
        ("accept", "application/json"),
        ("proxy-authorization", "Basic x"),
    ]
}

fn opus_body() -> String {
    json!({
        "model": "Claude-Opus-5[1m]",
        "max_tokens": 64,
        "thinking": {"type": "adaptive"},
        "system": [{"type": "text", "text": "x-anthropic-billing-header: cc_version=2.1.0",
                    "cache_control": {"type": "ephemeral"}}],
        "messages": [{"role": "user", "content": "hi"}],
        "safeguards": {"m": 1}
    })
    .to_string()
}

fn helper_body() -> String {
    json!({
        "model": "claude-sonnet-5",
        "max_tokens": 64,
        "thinking": {"type": "adaptive"},
        "metadata": {"user_id": "u"},
        "safeguards": [],
        "system": [{"type": "text", "text": "sys", "cache_control": {"type": "ephemeral"}}],
        "tools": [{"name": "Bash", "input_schema": {"type": "object"}, "cache_control": {"type": "ephemeral"}}],
        "messages": [
            {"role": "user", "content": [{"type": "text", "text": "hi", "cache_control": {"type": "ephemeral"}}]}
        ]
    })
    .to_string()
}

/// Claude Code's attribution block first, and thinking switched off (Z.ai's GLM-5.3 and later
/// answer that with a 400).
fn zai_rules_body() -> String {
    json!({
        "model": "claude-sonnet-5",
        "max_tokens": 64,
        "thinking": {"type": "disabled"},
        "system": [
            {"type": "text", "text": "x-anthropic-billing-header: cc_version=2.1.0"},
            {"type": "text", "text": "You are Claude Code"}
        ],
        "messages": [{"role": "user", "content": "hi"}]
    })
    .to_string()
}

fn adapt_body() -> String {
    json!({
        "model": "claude-haiku-5",
        "thinking": {"type": "adaptive"},
        "context_management": {},
        "output_config": {"effort": "low"},
        "metadata": {"user_id": "x"},
        "safeguards": [{"type": "dangerous_tool_use"}],
        "system": [{"type": "text", "text": "sys", "cache_control": {"type": "ephemeral"}}],
        "tools": [
            {"name": "Bash", "input_schema": {"type": "object"}},
            {"name": "web_search", "type": "web_search_20250305"}
        ],
        "messages": [
            {"role": "user", "content": "hi"},
            {"role": "system", "content": "remember this"},
            {"role": "assistant", "content": [
                {"type": "thinking", "thinking": "..."},
                {"type": "text", "text": "ok", "cache_control": {"type": "ephemeral"}}
            ]},
            {"role": "assistant", "content": [{"type": "redacted_thinking", "data": "x"}]},
            {"role": "user", "content": [{"type": "text", "text": "next"}]}
        ]
    })
    .to_string()
}

#[must_use]
pub fn wire_cases() -> Vec<WireCase> {
    let case = |name, kind, body: String| WireCase {
        name,
        kind,
        method: Method::POST,
        path: "/v1/messages?beta=true",
        headers: client_headers(),
        body,
        pinned: None,
        resolved: "",
    };
    let thinking_off =
        json!({"model": "claude-opus-5", "thinking": {"type": "disabled"}}).to_string();
    let bound = json!({"model": "claude-opus-5",
        "thinking": {"type": "adaptive", "block_binding": {"prefix_mismatch_behavior": "error"}}})
    .to_string();
    vec![
        case("session, 1M and thinking", Kind::Session, opus_body()),
        case("account, 1M and thinking", Kind::Account, opus_body()),
        WireCase {
            pinned: Some("claude-sonnet-5"),
            ..case("account pinned to a model", Kind::Account, opus_body())
        },
        case("account, thinking off", Kind::Account, thinking_off),
        case("account, thinking already bound", Kind::Account, bound),
        case(
            "account, body is not JSON",
            Kind::Account,
            "not json".into(),
        ),
        case(
            "session, body is not JSON",
            Kind::Session,
            "not json".into(),
        ),
        WireCase {
            method: Method::GET,
            path: "/v1/models?limit=100",
            ..case("account, a GET", Kind::Account, String::new())
        },
        WireCase {
            resolved: "glm-5.4",
            ..case("zai sonnet selector", Kind::Zai, helper_body())
        },
        WireCase {
            resolved: "glm-5.3-flash",
            ..case("zai haiku selector", Kind::Zai, helper_body())
        },
        WireCase {
            resolved: "glm-5.4",
            ..case("zai, body is not JSON", Kind::Zai, "not json".into())
        },
        WireCase {
            resolved: "glm-5.4",
            ..case(
                "zai, attribution block and disabled thinking",
                Kind::Zai,
                zai_rules_body(),
            )
        },
        WireCase {
            resolved: "glm-5.2",
            ..case(
                "zai, disabled thinking on a model that accepts it",
                Kind::Zai,
                zai_rules_body(),
            )
        },
        WireCase {
            resolved: "qwen-local",
            ..case("local Anthropic endpoint", Kind::Local, helper_body())
        },
        WireCase {
            resolved: "qwen-local",
            ..case("local endpoint needing adapt", Kind::Local, adapt_body())
        },
    ]
}

/// The headers as a map, repeated names kept in order.
#[must_use]
pub fn header_map(pairs: &[(&str, &str)]) -> HeaderMap {
    let mut out = HeaderMap::new();
    for (name, value) in pairs {
        out.append(
            HeaderName::from_bytes(name.as_bytes()).unwrap(),
            HeaderValue::from_str(value).unwrap(),
        );
    }
    out
}

/// Our own name without its version, so that a release changes no golden.
fn agent(value: &str) -> String {
    value.replace(crate::providers::wire::USER_AGENT, "cdeck/<version>")
}

/// What goes upstream, in the form the goldens hold: the URL, the headers sorted by name then
/// value (repeated values are one joined value by then), the body text.
#[must_use]
pub fn render(url: &str, headers: &HeaderMap, body: &[u8]) -> Value {
    let mut list: Vec<(String, String)> = headers
        .iter()
        .map(|(k, v)| (k.as_str().to_owned(), agent(v.to_str().unwrap())))
        .collect();
    list.sort();
    json!({
        "url": url,
        "headers": list.into_iter().map(|(k, v)| json!([k, v])).collect::<Vec<_>>(),
        "body": String::from_utf8_lossy(body),
    })
}

pub struct DecisionCase {
    pub name: String,
    pub status: u16,
    pub headers: Vec<(&'static str, &'static str)>,
    pub body: &'static str,
    pub error: Option<&'static str>,
    pub attempts: u64,
}

/// A fixed clock: 2026-12-21T00:00:00Z.
pub const NOW_MS: f64 = 1_797_811_200_000.0;

#[must_use]
pub fn decision_cases() -> Vec<DecisionCase> {
    let mut out = Vec::new();
    let mut add = |label: &str,
                   status: u16,
                   headers: &[(&'static str, &'static str)],
                   body: &'static str,
                   error: Option<&'static str>,
                   attempts: &[u64]| {
        for attempt in attempts {
            out.push(DecisionCase {
                name: format!("{label} (attempt {attempt})"),
                status,
                headers: headers.to_vec(),
                body,
                error,
                attempts: *attempt,
            });
        }
    };
    let spent = [
        ("anthropic-ratelimit-unified-status", "rejected"),
        ("anthropic-ratelimit-unified-5h-utilization", "1.0"),
        ("anthropic-ratelimit-unified-5h-reset", "1797825600"),
    ];
    let burst = [
        ("retry-after", "3"),
        ("anthropic-ratelimit-unified-5h-utilization", "0.5"),
    ];
    let model_own = [
        ("anthropic-ratelimit-unified-5h-utilization", "0.3"),
        ("anthropic-ratelimit-unified-7d-utilization", "0.4"),
        ("retry-after", "7200"),
    ];
    add("200", 200, &[], "{}", None, &[0]);
    add("401", 401, &[], "{\"error\":\"revoked\"}", None, &[0, 1]);
    add("403", 403, &[], "{}", None, &[0, 1]);
    add("429 quota", 429, &spent, "{}", None, &[0]);
    add("429 burst", 429, &burst, "{}", None, &[0, 1, 2]);
    add(
        "429 model's own limit",
        429,
        &model_own,
        "usage limit for opus",
        None,
        &[0],
    );
    add("429 bare", 429, &[], "{}", None, &[0, 2]);
    add("400", 400, &[], "bad model", None, &[0]);
    add("500", 500, &[], "{}", None, &[0, 1]);
    add("529", 529, &[], "{}", None, &[0, 1]);
    add(
        "transport error",
        0,
        &[],
        "",
        Some("connection refused"),
        &[0, 1],
    );
    out
}

pub const fn bases() -> (
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    &'static str,
) {
    (BASE, ZAI_BASE, LOCAL_BASE, TOKEN, KEY)
}
