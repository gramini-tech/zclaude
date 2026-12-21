//! The request an Anthropic account or session is sent: the model as normalised, thinking from
//! another organization bound rather than refused, and the betas an account's token needs.

use bytes::Bytes;
use http::Method;
use serde_json::{Value, json};

use super::API_BASE;
use crate::providers::body::Edits;
use crate::providers::wire;
use crate::providers::{Credential, HeaderPolicy, Outbound, Upstream};

pub const OAUTH_BETA: &str = "oauth-2025-04-20";
pub const CONTEXT_1M_BETA: &str = "context-1m-2025-08-07";
pub const THINKING_BINDING_BETA: &str = "thinking-binding-controls-2026-08-01";

/// The edits an account or session's body needs (Node's `rewriteBody`): the model as wanted,
/// and for an account, thinking from another organization dropped rather than refused. Empty:
/// send the bytes the client sent. Nothing is copied to decide it.
#[must_use]
pub fn rewrite_body(parsed: &Value, wanted: &str, account: bool) -> Edits {
    let mut edits = Edits::new();
    let Some(object) = parsed.as_object() else {
        return edits;
    };
    if !wanted.is_empty() && object.get("model").and_then(Value::as_str) != Some(wanted) {
        edits.set("model", wanted.into());
    }
    if account
        && let Some(Value::Object(thinking)) = object.get("thinking")
        && thinking.get("type").and_then(Value::as_str) != Some("disabled")
        && thinking
            .get("block_binding")
            .is_none_or(|b| b.is_null() || b == &json!(false))
    {
        let mut bound = thinking.clone();
        bound.insert(
            "block_binding".into(),
            json!({ "prefix_mismatch_behavior": "drop_block" }),
        );
        edits.set("thinking", Value::Object(bound));
    }
    edits
}

/// Node's `betasFor`: the client's, plus for an account the OAuth beta, the 1M beta when
/// asked for, and the thinking binding when the body carries one.
#[must_use]
pub fn betas_for(
    account: bool,
    client: &[String],
    one_million: bool,
    thinking_bound: bool,
) -> Vec<String> {
    let mut out = client.to_vec();
    if account {
        for (wanted, beta) in [
            (true, OAUTH_BETA),
            (one_million, CONTEXT_1M_BETA),
            (thinking_bound, THINKING_BINDING_BETA),
        ] {
            if wanted && !out.iter().any(|b| b == beta) {
                out.push(beta.to_owned());
            }
        }
    }
    out
}

pub fn prepare(policy: HeaderPolicy, out: &Outbound<'_>) -> Upstream {
    let account = matches!(out.credential, Credential::Secret(_));
    let edits = out
        .body
        .map(|parsed| rewrite_body(parsed, out.model, account))
        .unwrap_or_default();
    let thinking_bound = edits
        .get("thinking")
        .or_else(|| out.body.and_then(|b| b.get("thinking")))
        .and_then(|t| t.get("block_binding"))
        .is_some_and(|b| !b.is_null() && b != &json!(false));
    // The client's own buffer when nothing changes; else the parsed body written once.
    let body: Bytes = out
        .body
        .filter(|_| !edits.is_empty())
        .and_then(|parsed| edits.render(parsed, out.raw_body.len()))
        .unwrap_or_else(|| out.raw_body.clone());
    let betas = betas_for(
        account,
        &wire::client_betas(out.headers),
        out.one_million,
        thinking_bound,
    );
    let headers = wire::upstream_headers(policy, out.headers, out.credential, &betas, body.len());
    // A GET carries no body, whatever the client put in it; its length is still declared.
    let quiet = out.method == Method::GET || out.method == Method::HEAD;
    Upstream {
        method: out.method.clone(),
        url: format!("{}{}", out.endpoint.unwrap_or(API_BASE), out.path_and_query),
        headers,
        body: if quiet { Bytes::new() } else { body },
        translated: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn applied(parsed: &Value, edits: &Edits) -> Value {
        serde_json::from_slice(&edits.render(parsed, 0).unwrap()).unwrap()
    }

    #[test]
    fn rewrites_the_model_and_binds_thinking_as_node_does() {
        let body = json!({"model":"Claude-Opus-5[1m]","thinking":{"type":"adaptive"},"safeguards":{"m":1}});
        let for_session = applied(&body, &rewrite_body(&body, "claude-opus-5", false));
        assert_eq!(for_session["model"], "claude-opus-5");
        assert!(
            for_session["thinking"].get("block_binding").is_none(),
            "a session's own login is left alone"
        );
        let for_account = applied(&body, &rewrite_body(&body, "claude-opus-5", true));
        assert_eq!(
            for_account["thinking"]["block_binding"]["prefix_mismatch_behavior"],
            "drop_block"
        );
        assert_eq!(for_account["safeguards"], json!({"m":1}), "never touched");
        let plain = json!({"model":"claude-opus-5"});
        assert!(
            rewrite_body(&plain, "claude-opus-5", false).is_empty(),
            "already normalised: the client's bytes go"
        );
        let off = json!({"model":"claude-opus-5","thinking":{"type":"disabled"}});
        assert!(rewrite_body(&off, "claude-opus-5", true).is_empty());
    }

    #[test]
    fn adds_the_account_betas_and_leaves_a_sessions_alone() {
        let client = vec!["x".to_owned(), OAUTH_BETA.to_owned()];
        assert_eq!(
            betas_for(true, &client, true, true),
            ["x", OAUTH_BETA, CONTEXT_1M_BETA, THINKING_BINDING_BETA]
        );
        assert_eq!(betas_for(false, &client, true, true), client);
    }

    /// A conversation of about 500 KB, as the client sent it.
    fn large(model: &str) -> (Value, Bytes) {
        let turns: Vec<Value> = (0..500)
            .map(|n| {
                let role = if n % 2 == 0 { "user" } else { "assistant" };
                json!({ "role": role, "content": [{ "type": "text", "text": format!("{n}: {}", "x".repeat(1000)) }] })
            })
            .collect();
        let raw =
            Bytes::from(json!({ "model": model, "stream": true, "messages": turns }).to_string());
        assert!(raw.len() > 500_000);
        (serde_json::from_slice(&raw).unwrap(), raw)
    }

    fn sent(parsed: &Value, raw: &Bytes, model: &str) -> Upstream {
        let headers = http::HeaderMap::new();
        let credential = Credential::Session;
        prepare(
            HeaderPolicy::Passthrough,
            &Outbound {
                method: &Method::POST,
                path_and_query: "/v1/messages",
                headers: &headers,
                body: Some(parsed),
                raw_body: raw,
                account: "session",
                endpoint: None,
                model,
                one_million: false,
                credential: &credential,
                extra_headers: &[],
            },
        )
    }

    #[test]
    fn a_large_body_nothing_changes_is_the_clients_own_buffer_and_a_changed_one_is_written_once() {
        let (parsed, raw) = large("claude-opus-5");
        let same = sent(&parsed, &raw, "claude-opus-5");
        assert_eq!(
            same.body.as_ptr(),
            raw.as_ptr(),
            "the client's bytes, shared, not copied"
        );
        let (parsed, raw) = large("Claude-Opus-5[1m]");
        let changed = sent(&parsed, &raw, "claude-opus-5");
        assert_ne!(changed.body.as_ptr(), raw.as_ptr());
        let mut expected = parsed.clone();
        expected["model"] = json!("claude-opus-5");
        assert_eq!(
            changed.body,
            Bytes::from(expected.to_string()),
            "the parsed body written straight out with the model edited"
        );
        assert_eq!(
            changed.headers["content-length"].to_str().unwrap(),
            changed.body.len().to_string()
        );
    }
}
