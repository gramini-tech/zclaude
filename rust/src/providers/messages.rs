//! What a provider that is not Anthropic is sent of an Anthropic Messages request (Node's
//! body.js for zai and endpoint targets): the model swapped, what only Anthropic's API
//! understands removed, and for a local server the plain Messages subset.

use crate::providers::body::Body;
use bytes::Bytes;
use http::HeaderValue;
use serde_json::{Map, Value, json};

use super::wire;
use super::{HeaderPolicy, Outbound, Penalty, PenaltyScope, Reply, Upstream, Verdict};

/// Fields only Anthropic understands, which an endpoint never gets.
const ANTHROPIC_ONLY_FIELDS: [&str; 3] = ["context_management", "output_config", "thinking"];
/// Blocks only Anthropic understands: tools announced mid-conversation, and its thinking.
const ANTHROPIC_ONLY_BLOCKS: [&str; 3] = ["tool_addition", "thinking", "redacted_thinking"];

/// How much of the Anthropic dialect a provider takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dialect {
    /// Anthropic's own models behind another door (a Claude API key, a cloud, a gateway): the
    /// cache marks stay, and thinking that Anthropic did not sign goes, which it refuses.
    Claude,
    /// Anthropic's, whole (Z.ai): `cache_control` and `metadata` stripped, nothing else.
    Anthropic,
    /// The plain Messages subset a local server takes.
    Plain,
}

/// Node's `stripCacheControl`: off each system, tools and messages entry, and
/// off the blocks directly inside a message's content (one level only).
fn strip_cache_control(body: &mut Map<String, Value>) {
    for field in ["system", "tools", "messages"] {
        if let Some(Value::Array(entries)) = body.get_mut(field) {
            for entry in entries.iter_mut().filter_map(Value::as_object_mut) {
                entry.remove("cache_control");
                if let Some(Value::Array(blocks)) = entry.get_mut("content") {
                    for block in blocks.iter_mut().filter_map(Value::as_object_mut) {
                        block.remove("cache_control");
                    }
                }
            }
        }
    }
}

/// A message's content as blocks (a string becomes one text block).
fn blocks_of(content: Option<&Value>) -> Vec<Value> {
    match content {
        Some(Value::String(text)) => vec![json!({ "type": "text", "text": text })],
        Some(Value::Array(blocks)) => blocks.clone(),
        _ => Vec::new(),
    }
}

/// Node's `adaptForEndpoint`: the plain Messages subset a local server takes.
fn adapt_for_endpoint(body: &mut Map<String, Value>) {
    for field in ANTHROPIC_ONLY_FIELDS {
        body.remove(field);
    }
    if let Some(Value::Array(tools)) = body.get_mut("tools") {
        // `typeof input_schema === "object"`: null passes too, as in Node.
        tools.retain(|tool| {
            tool.get("input_schema")
                .is_some_and(|s| s.is_object() || s.is_null())
        });
        if tools.is_empty() {
            body.remove("tools");
        }
    }
    let given = body
        .get("messages")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut messages: Vec<Value> = Vec::new();
    let mut pending: Vec<Value> = Vec::new();
    for message in &given {
        if message.get("role").and_then(Value::as_str) == Some("system") {
            let text: Vec<String> = blocks_of(message.get("content"))
                .iter()
                .filter(|b| b.get("type").and_then(Value::as_str) == Some("text"))
                .filter_map(|b| {
                    b.get("text")
                        .and_then(Value::as_str)
                        .filter(|t| !t.is_empty())
                        .map(str::to_owned)
                })
                .collect();
            if !text.is_empty() {
                pending.push(json!({ "type": "text", "text": format!("<system-reminder>\n{}\n</system-reminder>", text.join("\n")) }));
            }
            continue;
        }
        let content: Vec<Value> = blocks_of(message.get("content"))
            .into_iter()
            .filter(|b| {
                !b.get("type")
                    .and_then(Value::as_str)
                    .is_some_and(|t| ANTHROPIC_ONLY_BLOCKS.contains(&t))
            })
            .collect();
        let mut kept = message.clone();
        if message.get("role").and_then(Value::as_str) == Some("user") && !pending.is_empty() {
            let mut joined = content;
            joined.append(&mut pending);
            if let Some(fields) = kept.as_object_mut() {
                fields.insert("content".to_owned(), Value::Array(joined));
            }
            messages.push(kept);
            continue;
        }
        if !content.is_empty() {
            if let Some(fields) = kept.as_object_mut() {
                fields.insert("content".to_owned(), Value::Array(content));
            }
            messages.push(kept);
        }
    }
    if !pending.is_empty() {
        match messages.last_mut() {
            Some(last) if last.get("role").and_then(Value::as_str) == Some("user") => {
                if let Some(Value::Array(content)) = last.get_mut("content") {
                    content.append(&mut pending);
                }
            }
            _ => messages.push(json!({ "role": "user", "content": pending })),
        }
    }
    body.insert("messages".into(), Value::Array(messages));
}

/// The body a non-Anthropic provider is sent: its model, `cache_control` and `metadata` off,
/// auto mode's `safeguards` off (only Anthropic runs that check; the router runs its own for
/// the reply), and for a local server the plain Messages subset.
#[must_use]
pub fn body_for(parsed: &Value, dialect: Dialect, model: &str) -> Option<Value> {
    let mut body = parsed.as_object()?.clone();
    if !model.is_empty() {
        body.insert("model".into(), model.into());
    }
    if dialect == Dialect::Claude {
        if let Some(messages) = body.get_mut("messages") {
            super::origin::drop_foreign(messages);
        }
    } else {
        strip_cache_control(&mut body);
    }
    body.remove("metadata");
    body.remove("safeguards");
    if dialect == Dialect::Plain {
        adapt_for_endpoint(&mut body);
    }
    Some(Value::Object(body))
}

/// One call to a provider that speaks Messages at `default_base` (or the account's endpoint):
/// the body shaped for its dialect, the credential as a bearer, no betas.
pub fn prepare(
    policy: HeaderPolicy,
    dialect: Dialect,
    default_base: &str,
    out: &Outbound<'_>,
) -> Upstream {
    prepare_with(policy, dialect, default_base, out, None, |_| {})
}

/// [`prepare`] for a provider with rules of its own: `tweak` reshapes the parsed body last
/// (it is not called for a body that was not JSON), and `user_agent` is sent when the driver
/// announces itself instead of passing the client's identity.
pub fn prepare_with(
    policy: HeaderPolicy,
    dialect: Dialect,
    default_base: &str,
    out: &Outbound<'_>,
    user_agent: Option<&'static str>,
    tweak: impl FnOnce(&mut Value),
) -> Upstream {
    let body = out
        .body
        .and_then(Body::tree)
        .and_then(|p| body_for(p, dialect, out.model))
        .map_or_else(
            || out.raw_body.clone(),
            |mut b| {
                tweak(&mut b);
                Bytes::from(b.to_string())
            },
        );
    let mut headers =
        wire::upstream_headers(policy, out.headers, &out.access.credential, &[], body.len());
    if let Some(agent) = user_agent {
        headers.insert(http::header::USER_AGENT, HeaderValue::from_static(agent));
    }
    let base = out.access.endpoint.as_deref().unwrap_or(default_base);
    Upstream {
        method: out.method.clone(),
        url: format!("{}{}", base.trim_end_matches('/'), out.path_and_query),
        headers,
        body,
        translated: false,
    }
}

/// Claude Code's first system block names the program that asks. Anthropic strips it only when
/// unchanged; any other server would read it as prompt text, so it is taken out for them. A system prompt of
/// one string loses its first line the same way.
pub(super) fn strip_billing_block(body: &mut Value) {
    let Some(system) = body.get_mut("system") else {
        return;
    };
    match system {
        Value::Array(blocks) => {
            let first_is_billing = blocks
                .first()
                .and_then(|b| b.get("text"))
                .and_then(Value::as_str)
                .is_some_and(|t| t.trim_start().starts_with(wire::BILLING_PREFIX));
            if first_is_billing {
                blocks.remove(0);
            }
            if blocks.is_empty() {
                body.as_object_mut().map(|o| o.remove("system"));
            }
        }
        Value::String(text) if text.trim_start().starts_with(wire::BILLING_PREFIX) => {
            let rest = text
                .split_once('\n')
                .map_or("", |(_, rest)| rest)
                .to_owned();
            if rest.trim().is_empty() {
                body.as_object_mut().map(|o| o.remove("system"));
            } else {
                *text = rest;
            }
        }
        _ => {}
    }
}

/// Node's `alternateDecision`: an answer is served (`None`, left to the ordinary rules); a
/// provider that could not be reached (or answered 5xx) sits out a minute; any other refusal
/// moves on unpenalised. With `leave_429`, a 429 is also left to the ordinary rules (Z.ai
/// reports its quota the way Anthropic does).
#[must_use]
pub fn alternate(reply: &Reply<'_>, leave_429: bool) -> Option<Verdict> {
    if reply.error.is_none() && (200..300).contains(&reply.status) {
        return None;
    }
    if leave_429 && reply.status == 429 && reply.error.is_none() {
        return None;
    }
    let unreachable = reply.error.is_some() || reply.status >= 500;
    let text = String::from_utf8_lossy(reply.body.unwrap_or_default());
    let why = match reply.error {
        Some(error) => format!("could not be reached ({error})"),
        None if text.is_empty() => format!("answered {}", reply.status),
        None => format!(
            "answered {}: {}",
            reply.status,
            text.chars().take(160).collect::<String>()
        ),
    };
    Some(Verdict::Next {
        penalty: unreachable.then(|| Penalty {
            scope: PenaltyScope::Account,
            for_ms: Some(60_000),
            why: why.clone(),
        }),
        why,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adapts_a_conversation_for_a_local_server_as_node_does() {
        let body = json!({
            "model": "claude-haiku-5",
            "thinking": {"type": "adaptive"},
            "context_management": {},
            "metadata": {"user_id": "x"},
            "safeguards": [{"type": "dangerous_tool_use"}],
            "system": [{"type": "text", "text": "sys", "cache_control": {"type": "ephemeral"}}],
            "tools": [{"name": "Bash", "input_schema": {"type": "object"}}, {"name": "web_search", "type": "web_search_20250305"}],
            "messages": [
                {"role": "user", "content": "hi"},
                {"role": "system", "content": "remember this"},
                {"role": "assistant", "content": [{"type": "thinking", "thinking": "…"}, {"type": "text", "text": "ok", "cache_control": {"type": "ephemeral"}}]},
                {"role": "assistant", "content": [{"type": "redacted_thinking", "data": "x"}]},
                {"role": "user", "content": [{"type": "text", "text": "next"}]}
            ]
        });
        let sent = body_for(&body, Dialect::Plain, "qwen-local").unwrap();
        assert_eq!(sent["model"], "qwen-local");
        for gone in ["thinking", "context_management", "metadata", "safeguards"] {
            assert!(sent.get(gone).is_none(), "{gone}");
        }
        assert_eq!(
            sent["tools"].as_array().unwrap().len(),
            1,
            "a server-side tool goes"
        );
        assert!(sent["system"][0].get("cache_control").is_none());
        let messages = sent["messages"].as_array().unwrap();
        assert_eq!(
            messages.len(),
            3,
            "the system turn folds in, an assistant turn of only thinking goes"
        );
        assert_eq!(
            messages[1]["content"],
            json!([{"type": "text", "text": "ok"}])
        );
        assert_eq!(
            messages[2]["content"][1]["text"],
            "<system-reminder>\nremember this\n</system-reminder>"
        );
    }

    #[test]
    fn strips_but_does_not_adapt_for_zai() {
        let body = json!({"model": "claude-sonnet-5", "thinking": {"type": "adaptive"}, "metadata": {}, "safeguards": []});
        let sent = body_for(&body, Dialect::Anthropic, "glm-5.4").unwrap();
        assert_eq!(sent["model"], "glm-5.4");
        assert!(sent.get("thinking").is_some(), "Z.ai keeps thinking");
        assert!(sent.get("metadata").is_none() && sent.get("safeguards").is_none());
    }
}
