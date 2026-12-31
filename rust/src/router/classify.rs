//! What a request is, read once from its body and headers (Node's
//! router/classify.js, affinity.js `cacheTtlOf` and `conversationKey`, and
//! handler.js `describeRequest`; port spec 2.2).

use http::HeaderMap;
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::model::tiers::{Tier, Tiers};
use crate::providers::body::{Body, Shape};

const DEFAULT_TTL_MS: u64 = 300_000;
const HOUR_MS: u64 = 3_600_000;

#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)] // independent flags, each a field of Node's JSON
pub struct Request {
    pub model: String,
    /// Trimmed, one trailing `[1m]` removed, lowercased.
    pub normalized: String,
    /// What the route table is asked: the tier the model id names ([`Tiers::of_asked`]).
    pub tier: Tier,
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
    /// `x-cdeck-profile`: the profile the session started on.
    pub session_profile: Option<String>,
    /// `x-cdeck-without`: plans whose program gave the session that asks nothing a moment ago.
    pub without: Vec<String>,
    /// `x-cdeck-request`: the id a session's log knows this request by.
    pub id: Option<String>,
    /// The session that asks: `x-cdeck-session`, the one a worker's ticket is for, or Claude
    /// Code's own id.
    pub team: Option<String>,
    /// `x-cdeck-why`: what it is for, where it is no turn of the session's own.
    pub why: Option<String>,
    /// `x-cdeck-agent`: the kind of session that a session has started, as roles.json names kinds.
    pub agent: Option<String>,
    /// From our own harness (set by the server, which saw its ticket).
    pub native: bool,
    /// `x-cdeck-size`: its tokens, as the session that asks has counted them.
    pub size: Option<u64>,
    pub max_tokens: u64,
    /// 1 h when any block asks for a one-hour cache, else 5 min.
    pub cache_ttl_ms: u64,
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
fn fallback_check(user_id: Option<&str>) -> bool {
    user_id
        .filter(|id| id.contains("fallback_check"))
        .and_then(|id| serde_json::from_str::<Value>(id).ok())
        .and_then(|v| v.get("fallback_check").cloned())
        .is_some_and(|v| v == 1 || v == true)
}

fn left_out(headers: &HeaderMap) -> Vec<String> {
    let said = headers.get("x-cdeck-without");
    let said = said.and_then(|names| names.to_str().ok());
    let names = said.unwrap_or_default().split(',').map(str::trim);
    let names = names.filter(|name| !name.is_empty());
    names.map(str::to_owned).collect()
}

impl Request {
    /// Read a request; `body` is `None` when it did not parse as JSON.
    #[must_use]
    pub fn read(body: Option<&Body>, headers: &HeaderMap, tiers: &Tiers) -> Self {
        let nothing = Shape::default();
        let shape = body.map_or(&nothing, |b| &b.shape);
        let normalized = normalize_model(&shape.model);
        let betas = crate::providers::wire::client_betas(headers);
        let system_text = slice_utf16(&shape.system, 8192);
        let ours = |name: &str| {
            headers
                .get(name)
                .and_then(|v| v.to_str().ok())
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(str::to_owned)
        };
        Self {
            tier: tiers.of_asked(&normalized),
            one_million: strip_one_million(&shape.model).is_some(),
            tool_names: shape.tool_names.clone(),
            first_user_text: shape
                .first_user
                .as_ref()
                .and_then(|texts| texts.first())
                .map_or_else(String::new, |text| slice_utf16(text, 4096)),
            command_check: names_the_monitor(&system_text)
                || fallback_check(shape.user_id.as_deref()),
            auto_mode_check: shape.safeguards
                || betas.iter().any(|b| b.starts_with("dangerous-tool-use-")),
            needs_tools: shape.tools > 0,
            session_profile: ours("x-cdeck-profile"),
            without: left_out(headers),
            id: ours("x-cdeck-request"),
            team: ours("x-cdeck-session").or_else(|| {
                let key = crate::providers::session_key(headers, "");
                (!key.is_empty()).then(|| key.to_owned())
            }),
            why: ours("x-cdeck-why"),
            agent: ours("x-cdeck-agent"),
            native: false,
            size: ours("x-cdeck-size").and_then(|tokens| tokens.parse().ok()),
            max_tokens: Some(shape.max_tokens)
                .filter(|n| *n <= 9_007_199_254_740_991)
                .unwrap_or(0),
            cache_ttl_ms: if shape.hour_cache {
                HOUR_MS
            } else {
                DEFAULT_TTL_MS
            },
            system_text,
            betas,
            model: shape.model.clone(),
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tier_of(model: &str) -> Tier {
        let body = json!({ "model": model });
        Request::read(
            Some(&Body::from(&body)),
            &HeaderMap::new(),
            &Tiers::built_in(),
        )
        .tier
    }

    #[test]
    fn a_claude_family_is_its_tier_another_model_is_its_table_tier_else_t2() {
        assert_eq!(tier_of("claude-fable-5-2"), Tier::T1);
        assert_eq!(tier_of("claude-opus-5-5[1m]"), Tier::T2);
        assert_eq!(tier_of(" Claude-Sonnet-5-5 "), Tier::T3);
        assert_eq!(tier_of("claude-haiku-5-5"), Tier::T4);
        assert_eq!(tier_of("glm-5.4"), Tier::T3, "owner ruling, 21 Dec");
        assert_eq!(tier_of("glm-5.3-flash"), Tier::T5);
        assert_eq!(tier_of("some-new-model"), Tier::T2);
        assert_eq!(tier_of("claude-3-7-whatever"), Tier::T2);
        let none = Request::read(None, &HeaderMap::new(), &Tiers::built_in());
        assert_eq!(
            none.tier,
            Tier::T2,
            "a body that is not JSON is master work"
        );
    }
}
