//! What a request is, read once from its body and headers (Node's
//! router/classify.js, affinity.js `cacheTtlOf` and `conversationKey`, and
//! handler.js `describeRequest`; port spec 2.2).

use http::HeaderMap;
use serde_json::Value;
use sha2::{Digest, Sha256};

/// The classes the route table has an answer for, in the order a model id is matched.
const CLASSES: [&str; 4] = ["fable", "opus", "sonnet", "haiku"];
pub const UNKNOWN_CLASS: &str = "unknown";
const DEFAULT_TTL_MS: u64 = 300_000;
const HOUR_MS: u64 = 3_600_000;

#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)] // independent flags, each a field of Node's JSON
pub struct Request {
    pub model: String,
    /// Trimmed, one trailing `[1m]` removed, lowercased.
    pub normalized: String,
    pub klass: &'static str,
    /// The raw model ends in `[1m]` (one-million context).
    pub one_million: bool,
    pub betas: Vec<String>,
    pub tool_names: Vec<String>,
    /// The system prompt, first 8192 UTF-16 units: for the conversation key only.
    pub system_text: String,
    /// The first user turn's text, first 4096 UTF-16 units.
    pub first_user_text: String,
    /// Claude Code's own command check: never handed to a helper.
    pub command_check: bool,
    /// The turn carries auto mode's server check (the `safeguards` field or its beta).
    pub auto_mode_check: bool,
    pub needs_tools: bool,
    /// `x-zclaude-profile`: the profile the session started on.
    pub session_profile: Option<String>,
    pub max_tokens: u64,
    /// 1 h when any block asks for a one-hour cache, else 5 min.
    pub cache_ttl_ms: u64,
}

/// Node's `classOf` on a normalised id: `claude-*` ids by the class word they contain, else opus; other ids none.
#[must_use]
pub fn class_of(normalized: &str) -> Option<&'static str> {
    if !normalized.starts_with("claude-") {
        return None;
    }
    Some(
        CLASSES
            .iter()
            .copied()
            .find(|class| normalized.contains(class))
            .unwrap_or("opus"),
    )
}

/// Node's `normalizeModelId`.
#[must_use]
pub fn normalize_model(model: &str) -> String {
    let trimmed = model.trim();
    let cut = strip_one_million(trimmed).unwrap_or(trimmed);
    cut.to_lowercase()
}

fn strip_one_million(model: &str) -> Option<&str> {
    let split = model.len().checked_sub(4)?;
    let tail = model.get(split..)?;
    tail.eq_ignore_ascii_case("[1m]").then(|| &model[..split])
}

/// JavaScript's `slice(0, n)` on a string: n UTF-16 units; a split surrogate
/// pair becomes U+FFFD, as it does when Node hashes the sliced string.
fn slice_utf16(text: &str, units: usize) -> String {
    let cut: Vec<u16> = text.encode_utf16().take(units).collect();
    String::from_utf16_lossy(&cut)
}

/// Node's `systemText`.
fn system_text(system: Option<&Value>) -> String {
    match system {
        Some(Value::String(text)) => slice_utf16(text, 8192),
        Some(Value::Array(entries)) => {
            let joined = entries
                .iter()
                .map(|entry| entry.get("text").and_then(Value::as_str).unwrap_or(""))
                .collect::<Vec<_>>()
                .join("\n");
            slice_utf16(&joined, 8192)
        }
        _ => String::new(),
    }
}

/// Node's `firstUserText`.
fn first_user_text(messages: Option<&Value>) -> String {
    let Some(first) = messages.and_then(Value::as_array).and_then(|m| {
        m.iter()
            .find(|m| m.get("role").and_then(Value::as_str) == Some("user"))
    }) else {
        return String::new();
    };
    let text = match first.get("content") {
        Some(Value::String(text)) => text.as_str(),
        Some(Value::Array(blocks)) => blocks
            .iter()
            .find(|b| {
                b.get("type").and_then(Value::as_str) == Some("text")
                    && b.get("text").is_some_and(Value::is_string)
            })
            .and_then(|b| b.get("text").and_then(Value::as_str))
            .unwrap_or(""),
        _ => "",
    };
    slice_utf16(text, 4096)
}

/// Node's `cacheTtlOf`: one hour if any block, at any depth of `content`, asks for it.
fn cache_ttl_ms(body: &Value) -> u64 {
    fn visit(blocks: Option<&Value>) -> bool {
        blocks.and_then(Value::as_array).is_some_and(|blocks| {
            blocks.iter().any(|block| {
                block.pointer("/cache_control/ttl").and_then(Value::as_str) == Some("1h")
                    || visit(block.get("content"))
            })
        })
    }
    if ["system", "tools", "messages"]
        .iter()
        .any(|field| visit(body.get(field)))
    {
        HOUR_MS
    } else {
        DEFAULT_TTL_MS
    }
}

/// `/\bsecurity monitor for autonomous\b/iu`: ASCII word boundaries, any case.
fn names_the_monitor(text: &str) -> bool {
    const PHRASE: &str = "security monitor for autonomous";
    let lower = text.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let word = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    lower.match_indices(PHRASE).any(|(at, _)| {
        let before = at
            .checked_sub(1)
            .and_then(|i| bytes.get(i))
            .is_none_or(|b| !word(*b));
        let after = bytes.get(at + PHRASE.len()).is_none_or(|b| !word(*b));
        before && after
    })
}

/// Claude Code's `"fallback_check":1` in the JSON of `metadata.user_id`.
fn fallback_check(body: &Value) -> bool {
    let Some(id) = body.pointer("/metadata/user_id").and_then(Value::as_str) else {
        return false;
    };
    if !id.contains("fallback_check") {
        return false;
    }
    serde_json::from_str::<Value>(id)
        .ok()
        .and_then(|v| v.get("fallback_check").cloned())
        .is_some_and(|v| v == 1 || v == true)
}

/// Node's `parseBetas`: comma lists over repeated headers, trimmed, first occurrence kept.
#[must_use]
pub fn parse_betas(headers: &HeaderMap) -> Vec<String> {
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

impl Request {
    /// Read a request; `body` is `None` when it did not parse as JSON.
    #[must_use]
    pub fn read(body: Option<&Value>, headers: &HeaderMap) -> Self {
        let empty = Value::Null;
        let body = body.unwrap_or(&empty);
        let model = body
            .get("model")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let normalized = normalize_model(&model);
        let tools = body.get("tools").and_then(Value::as_array);
        let betas = parse_betas(headers);
        let system_text = system_text(body.get("system"));
        Self {
            klass: class_of(&normalized).unwrap_or(UNKNOWN_CLASS),
            one_million: strip_one_million(&model).is_some(),
            tool_names: tools
                .map(|tools| {
                    tools
                        .iter()
                        .filter_map(|t| t.get("name").and_then(Value::as_str))
                        .filter(|n| !n.is_empty())
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default(),
            first_user_text: first_user_text(body.get("messages")),
            command_check: names_the_monitor(&system_text) || fallback_check(body),
            auto_mode_check: body.get("safeguards").is_some()
                || betas.iter().any(|b| b.starts_with("dangerous-tool-use-")),
            needs_tools: tools.is_some_and(|t| !t.is_empty()),
            session_profile: headers
                .get("x-zclaude-profile")
                .and_then(|v| v.to_str().ok())
                .map(str::trim)
                .filter(|p| !p.is_empty())
                .map(str::to_owned),
            max_tokens: body
                .get("max_tokens")
                .and_then(Value::as_u64)
                .filter(|n| *n <= 9_007_199_254_740_991)
                .unwrap_or(0),
            cache_ttl_ms: cache_ttl_ms(body),
            system_text,
            betas,
            model,
            normalized,
        }
    }

    /// Node's `conversationKey`: 16 hex of SHA-256 over the version tag, the
    /// system text, the tool names and the first user turn, NUL-separated.
    #[must_use]
    pub fn conversation_key(&self) -> String {
        let joined = [
            "zclaude-router-1",
            &self.system_text,
            &self.tool_names.join(","),
            &self.first_user_text,
        ]
        .join("\0");
        let digest = Sha256::digest(joined.as_bytes());
        digest
            .iter()
            .take(8)
            .fold(String::with_capacity(16), |mut out, b| {
                use std::fmt::Write as _;
                let _ = write!(out, "{b:02x}");
                out
            })
    }
}
