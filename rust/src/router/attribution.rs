//! Which subagent a request belongs to (decided 20 Dec 2026: role attribution by matching).
//!
//! The main agent starts a subagent with an `Agent` (formerly `Task`) tool call that carries
//! `subagent_type` and `prompt`; the router reads it from the main agent's response as it
//! passes. The subagent's first request carries that prompt in its first user turn (Claude
//! Code may put context blocks before it), so the router matches the two and tags the
//! subagent's conversation, keyed by its system prompt, tool names and whole first turn,
//! which every later request of that conversation repeats. The role follows from the
//! subagent type through roles.json (`Settings::role_of_agent`), read at each request so a
//! change of the map applies at once.

use std::sync::Mutex;

use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::router::classify::Request;

/// The tool names that start a subagent.
pub const AGENT_TOOLS: [&str; 2] = ["Agent", "Task"];
/// An announced subagent that never sent its first request is forgotten after this.
const PENDING_MS: u64 = 15 * 60 * 1000;
/// A tagged conversation idle this long is forgotten (a subagent's work runs for minutes).
const TAG_IDLE_MS: u64 = 6 * 60 * 60 * 1000;
const MAX_PENDING: usize = 256;
const MAX_TAGS: usize = 2000;
/// Prompts shorter than this must equal a text block of the first turn; longer ones may be
/// found inside one (Claude Code can wrap or prefix the prompt).
const CONTAINED_FROM: usize = 64;

/// One subagent the main agent started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentCall {
    /// `subagent_type`; Claude Code's default when the call names none.
    pub agent: String,
    pub prompt: String,
}

/// An Agent tool call's input, when it carries a prompt.
#[must_use]
pub fn agent_call(input: &Value) -> Option<AgentCall> {
    let prompt = input.get("prompt")?.as_str()?.trim();
    if prompt.is_empty() {
        return None;
    }
    let agent = input
        .get("subagent_type")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|a| !a.is_empty())
        .unwrap_or("general-purpose");
    Some(AgentCall {
        agent: agent.to_owned(),
        prompt: prompt.to_owned(),
    })
}

/// The Agent calls in a reply that came whole (its `content` blocks).
#[must_use]
pub fn agent_calls_in(message: &Value) -> Vec<AgentCall> {
    message
        .get("content")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|b| b.get("type").and_then(Value::as_str) == Some("tool_use"))
        .filter(|b| {
            b.get("name")
                .and_then(Value::as_str)
                .is_some_and(|n| AGENT_TOOLS.contains(&n))
        })
        .filter_map(|b| b.get("input").and_then(agent_call))
        .collect()
}

/// Every text of the request's first user turn: a string, or each text block.
fn first_turn(body: &Value) -> Vec<&str> {
    let Some(first) = body
        .get("messages")
        .and_then(Value::as_array)
        .and_then(|m| {
            m.iter()
                .find(|m| m.get("role").and_then(Value::as_str) == Some("user"))
        })
    else {
        return Vec::new();
    };
    match first.get("content") {
        Some(Value::String(text)) => vec![text.as_str()],
        Some(Value::Array(blocks)) => blocks
            .iter()
            .filter(|b| b.get("type").and_then(Value::as_str) == Some("text"))
            .filter_map(|b| b.get("text").and_then(Value::as_str))
            .collect(),
        _ => Vec::new(),
    }
}

fn carries(texts: &[&str], prompt: &str) -> bool {
    texts.iter().any(|text| {
        let text = text.trim();
        text == prompt || (prompt.len() >= CONTAINED_FROM && text.contains(prompt))
    })
}

/// The conversation's key: system prompt, tool names and the whole first turn.
fn key_of(request: &Request, texts: &[&str]) -> String {
    let mut hash = Sha256::new();
    for part in [
        "zclaude-subagent-1",
        &request.system_text,
        &request.tool_names.join(","),
    ] {
        hash.update(part.as_bytes());
        hash.update([0]);
    }
    for text in texts {
        hash.update(text.as_bytes());
        hash.update([0]);
    }
    hash.finalize()
        .iter()
        .take(12)
        .fold(String::with_capacity(24), |mut out, b| {
            use std::fmt::Write as _;
            let _ = write!(out, "{b:02x}");
            out
        })
}

#[derive(Debug, Default)]
struct Inner {
    /// Started and not yet seen, oldest first: the call and when it was read.
    pending: Vec<(AgentCall, u64)>,
    /// Tagged conversations: key, subagent type, last seen.
    tags: Vec<(String, String, u64)>,
}

/// The router's attribution state, shared by every request.
#[derive(Debug, Default)]
pub struct Attribution {
    inner: Mutex<Inner>,
}

impl Attribution {
    /// The main agent started these subagents: their first requests are expected.
    pub fn expect(&self, calls: Vec<AgentCall>, now_ms: u64) {
        if calls.is_empty() {
            return;
        }
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for call in calls {
            tracing::debug!(agent = %call.agent, "a subagent is expected");
            inner.pending.push((call, now_ms));
        }
        let excess = inner.pending.len().saturating_sub(MAX_PENDING);
        inner.pending.drain(..excess);
    }

    /// The subagent type of the conversation this request belongs to, or `None` for the main
    /// agent and its helpers. A first request that carries an expected prompt is tagged.
    pub fn agent_of(&self, body: &Value, request: &Request, now_ms: u64) -> Option<String> {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        inner
            .pending
            .retain(|(_, at)| now_ms.saturating_sub(*at) <= PENDING_MS);
        inner
            .tags
            .retain(|(_, _, at)| now_ms.saturating_sub(*at) <= TAG_IDLE_MS);
        if inner.pending.is_empty() && inner.tags.is_empty() {
            return None;
        }
        let texts = first_turn(body);
        if texts.is_empty() {
            return None;
        }
        let key = key_of(request, &texts);
        if let Some(at) = inner.tags.iter().position(|(k, ..)| *k == key) {
            let (k, agent, _) = inner.tags.remove(at);
            inner.tags.push((k, agent.clone(), now_ms));
            return Some(agent);
        }
        let at = inner
            .pending
            .iter()
            .position(|(call, _)| carries(&texts, &call.prompt))?;
        let (call, _) = inner.pending.remove(at);
        inner.tags.push((key, call.agent.clone(), now_ms));
        let excess = inner.tags.len().saturating_sub(MAX_TAGS);
        inner.tags.drain(..excess);
        tracing::debug!(agent = %call.agent, "a subagent's conversation is tagged");
        Some(call.agent)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// The main agent's reply as the API returns it whole, with the Agent call Claude Code makes.
    fn main_reply() -> Value {
        json!({
            "id": "msg_01", "type": "message", "role": "assistant", "model": "claude-opus-4-1",
            "content": [
                { "type": "text", "text": "I'll have a researcher look." },
                { "type": "tool_use", "id": "toolu_01", "name": "Agent", "input": {
                    "description": "Survey the ranking",
                    "subagent_type": "Explore",
                    "prompt": "Find every caller of router::rank::rank and say what each passes as the class, with file and line."
                } },
                { "type": "tool_use", "id": "toolu_02", "name": "Task", "input": { "prompt": "Write the changelog entry." } },
                { "type": "tool_use", "id": "toolu_03", "name": "Read", "input": { "file_path": "/x" } }
            ],
            "stop_reason": "tool_use"
        })
    }

    /// A subagent's first request as Claude Code sends it: its own system prompt and tools, and
    /// a first user turn whose context blocks come before the prompt.
    fn first_request(prompt: &str, extra_turns: bool) -> Value {
        let mut messages = vec![json!({ "role": "user", "content": [
            { "type": "text", "text": "<system-reminder>\nContents of CLAUDE.md ...\n</system-reminder>" },
            { "type": "text", "text": prompt, "cache_control": { "type": "ephemeral" } }
        ] })];
        if extra_turns {
            messages.push(
                json!({ "role": "assistant", "content": [{ "type": "text", "text": "Looking." }] }),
            );
            messages.push(json!({ "role": "user", "content": [{ "type": "tool_result", "tool_use_id": "t", "content": "ok" }] }));
        }
        json!({
            "model": "claude-sonnet-4-5",
            "system": [{ "type": "text", "text": "You are a file search specialist for Claude Code." }],
            "tools": [{ "name": "Glob" }, { "name": "Grep" }, { "name": "Read" }],
            "messages": messages,
            "max_tokens": 32000,
            "stream": true
        })
    }

    fn read(body: &Value) -> Request {
        Request::read(
            Some(body),
            &http::HeaderMap::new(),
            &crate::model::tiers::Tiers::built_in(),
        )
    }

    #[test]
    fn reads_agent_and_task_calls_from_a_whole_reply() {
        let calls = agent_calls_in(&main_reply());
        assert_eq!(calls.len(), 2, "Read is not a subagent");
        assert_eq!(calls[0].agent, "Explore");
        assert_eq!(
            calls[1],
            AgentCall {
                agent: "general-purpose".into(),
                prompt: "Write the changelog entry.".into()
            },
            "a call naming no type is Claude Code's default"
        );
    }

    #[test]
    fn tags_a_subagents_conversation_from_its_first_request_and_keeps_it() {
        let attribution = Attribution::default();
        let calls = agent_calls_in(&main_reply());
        let prompt = calls[0].prompt.clone();
        let main_turn = json!({ "model": "claude-opus-4-1", "system": "You are Claude Code.",
            "messages": [{ "role": "user", "content": "fix the ranking" }] });
        assert_eq!(
            attribution.agent_of(&main_turn, &read(&main_turn), 1),
            None,
            "nothing expected yet"
        );
        attribution.expect(calls, 10);
        assert_eq!(
            attribution.agent_of(&main_turn, &read(&main_turn), 11),
            None,
            "the main agent's own turn is no subagent"
        );
        let first = first_request(&prompt, false);
        assert_eq!(
            attribution.agent_of(&first, &read(&first), 20).as_deref(),
            Some("Explore")
        );
        let later = first_request(&prompt, true);
        assert_eq!(
            attribution
                .agent_of(&later, &read(&later), 30_000)
                .as_deref(),
            Some("Explore"),
            "every later request of the conversation is the same subagent's"
        );
        let other = first_request("Write the changelog entry, then more.", false);
        assert_eq!(
            attribution.agent_of(&other, &read(&other), 40),
            None,
            "a short prompt is never found inside another text"
        );
        let short = first_request("Write the changelog entry.", false);
        assert_eq!(
            attribution.agent_of(&short, &read(&short), 50).as_deref(),
            Some("general-purpose"),
            "a short prompt matches a whole text block"
        );
        let twin = first_request("Write the changelog entry.", false);
        let twin_turn = json!({ "model": "claude-sonnet-4-5", "system": "Another agent.",
            "messages": twin["messages"].clone() });
        assert_eq!(
            attribution.agent_of(&twin_turn, &read(&twin_turn), 60),
            None,
            "each expected subagent is matched once"
        );
    }

    #[test]
    fn forgets_a_subagent_that_never_came() {
        let attribution = Attribution::default();
        attribution.expect(agent_calls_in(&main_reply()), 0);
        let prompt = agent_calls_in(&main_reply())[0].prompt.clone();
        let late = first_request(&prompt, false);
        assert_eq!(
            attribution.agent_of(&late, &read(&late), PENDING_MS + 1),
            None
        );
    }
}
