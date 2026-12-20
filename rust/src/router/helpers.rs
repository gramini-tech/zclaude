//! What a helper (Z.ai, a local server) is sent, and what its answer means
//! (Node's body.js for zai/endpoint targets and handler.js `alternateDecision`).

use serde_json::{Map, Value, json};

use crate::router::retry::{Action, Decision};

/// Fields only Anthropic understands, which an endpoint never gets.
const ANTHROPIC_ONLY_FIELDS: [&str; 3] = ["context_management", "output_config", "thinking"];
/// Blocks only Anthropic understands: tools announced mid-conversation, and its thinking.
const ANTHROPIC_ONLY_BLOCKS: [&str; 3] = ["tool_addition", "thinking", "redacted_thinking"];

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

/// Whether a helper is a local server (adapted) or Z.ai (stripped only).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Helper {
    Zai,
    Endpoint,
}

/// The body a helper is sent: its model, `cache_control` and `metadata` off,
/// auto mode's `safeguards` off (only Anthropic runs that check; the router
/// runs its own for the reply), and for an endpoint the plain Messages subset.
#[must_use]
pub fn helper_body(parsed: &Value, helper: Helper, model: &str) -> Option<Value> {
    let mut body = parsed.as_object()?.clone();
    if !model.is_empty() {
        body.insert("model".into(), model.into());
    }
    strip_cache_control(&mut body);
    body.remove("metadata");
    body.remove("safeguards");
    if helper == Helper::Endpoint {
        adapt_for_endpoint(&mut body);
    }
    Some(Value::Object(body))
}

/// Node's `alternateDecision`: an answer is served; a helper that could not
/// be reached (or answered 5xx) sits out a minute; any other refusal moves on
/// unpenalised. A Z.ai 429 is left to the ordinary rules.
#[must_use]
pub fn alternate_decision(
    helper: Helper,
    status: u16,
    error: Option<&str>,
    text: &str,
) -> Option<Decision> {
    if error.is_none() && (200..300).contains(&status) {
        return None;
    }
    if helper == Helper::Zai && status == 429 && error.is_none() {
        return None;
    }
    let unreachable = error.is_some() || status >= 500;
    let why = match error {
        Some(error) => format!("could not be reached ({error})"),
        None if text.is_empty() => format!("answered {status}"),
        None => format!(
            "answered {status}: {}",
            text.chars().take(160).collect::<String>()
        ),
    };
    Some(Decision {
        action: Action::NextTarget,
        wait_ms: 0,
        penalise: unreachable,
        penalty_ms: unreachable.then_some(60_000),
        scope: None,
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
        let sent = helper_body(&body, Helper::Endpoint, "qwen-local").unwrap();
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
        let sent = helper_body(&body, Helper::Zai, "glm-5.4").unwrap();
        assert_eq!(sent["model"], "glm-5.4");
        assert!(sent.get("thinking").is_some(), "Z.ai keeps thinking");
        assert!(sent.get("metadata").is_none() && sent.get("safeguards").is_none());
    }

    #[test]
    fn decides_a_helpers_answer_as_node_does() {
        assert!(alternate_decision(Helper::Endpoint, 200, None, "").is_none());
        let down = alternate_decision(Helper::Endpoint, 0, Some("connection refused"), "").unwrap();
        assert!(down.penalise && down.penalty_ms == Some(60_000));
        let refused = alternate_decision(Helper::Zai, 400, None, "bad model").unwrap();
        assert!(!refused.penalise, "a 4xx moves on unpenalised");
        assert_eq!(refused.why, "answered 400: bad model");
        assert!(
            alternate_decision(Helper::Zai, 429, None, "").is_none(),
            "Z.ai's 429 follows the ordinary rules"
        );
        assert!(
            alternate_decision(Helper::Endpoint, 503, None, "")
                .unwrap()
                .penalise
        );
    }
}
