//! The request an Anthropic account or session is sent: the model as normalised, thinking from
//! another organization bound rather than refused, and the betas an account's token needs.

use bytes::Bytes;
use http::Method;
use serde_json::{Value, json};

use super::API_BASE;
use crate::providers::body::{Body, Edits, Field};
use crate::providers::{HeaderPolicy, Outbound, Upstream};
use crate::providers::{origin, wire};

pub const OAUTH_BETA: &str = "oauth-2025-04-20";
pub const CONTEXT_1M_BETA: &str = "context-1m-2025-08-07";
pub const THINKING_BINDING_BETA: &str = "thinking-binding-controls-2026-08-01";

/// The edits an account or session's body needs (Node's `rewriteBody`): the model as wanted,
/// for an account, thinking from another organization dropped rather than refused, and what
/// another provider wrote taken out, which would be refused on every request after it. Empty:
/// send the bytes the client sent. Nothing is copied to decide it.
#[must_use]
pub fn rewrite_body(body: &Body, wanted: &str, account: bool) -> Edits {
    let mut edits = Edits::new();
    if !body.is_object() {
        return edits;
    }
    if !wanted.is_empty() && body.shape.model != wanted {
        edits.set(Field::Model, wanted.into());
    }
    if account
        && let Some(Value::Object(mut thinking)) = body.thinking()
        && thinking.get("type").and_then(Value::as_str) != Some("disabled")
        && thinking
            .get("block_binding")
            .is_none_or(|b| b.is_null() || b == &json!(false))
    {
        thinking.insert(
            "block_binding".into(),
            json!({ "prefix_mismatch_behavior": "drop_block" }),
        );
        edits.set(Field::Thinking, Value::Object(thinking));
    }
    if body.shape.foreign
        && let Some(mut messages) = body.messages()
    {
        origin::drop_foreign(&mut messages);
        edits.set(Field::Messages, messages);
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
    let account = out.access.credential.token().is_some();
    let edits = out
        .body
        .map(|parsed| rewrite_body(parsed, out.model, account))
        .unwrap_or_default();
    let thinking_bound = edits
        .get(Field::Thinking)
        .cloned()
        .or_else(|| out.body.and_then(Body::thinking))
        .as_ref()
        .and_then(|t| t.get("block_binding"))
        .is_some_and(|b| !b.is_null() && b != &json!(false));
    // The client's own buffer when nothing changes; else its bytes with the new values in place.
    let body: Bytes = out
        .body
        .map_or_else(|| out.raw_body.clone(), |body| edits.apply(body));
    let betas = betas_for(
        account,
        &wire::client_betas(out.headers),
        out.one_million,
        thinking_bound,
    );
    let headers = wire::upstream_headers(
        policy,
        out.headers,
        &out.access.credential,
        &betas,
        body.len(),
    );
    // A GET carries no body, whatever the client put in it; its length is still declared.
    let quiet = out.method == Method::GET || out.method == Method::HEAD;
    Upstream {
        method: out.method.clone(),
        url: format!(
            "{}{}",
            out.access.endpoint.as_deref().unwrap_or(API_BASE),
            out.path_and_query
        ),
        headers,
        body: if quiet { Bytes::new() } else { body },
        translated: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::{Access, Credential};

    fn applied(body: &Body, edits: &Edits) -> Value {
        serde_json::from_slice(&edits.apply(body)).unwrap()
    }

    #[test]
    fn rewrites_the_model_and_binds_thinking_as_node_does() {
        let body = json!({"model":"Claude-Opus-5[1m]","thinking":{"type":"adaptive"},"safeguards":{"m":1}});
        let body = Body::from(&body);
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
        let plain = Body::from(&json!({"model":"claude-opus-5"}));
        assert!(
            rewrite_body(&plain, "claude-opus-5", false).is_empty(),
            "already normalised: the client's bytes go"
        );
        let off = Body::from(&json!({"model":"claude-opus-5","thinking":{"type":"disabled"}}));
        assert!(rewrite_body(&off, "claude-opus-5", true).is_empty());
    }

    #[test]
    fn what_another_provider_wrote_is_taken_out_and_the_rest_keeps_its_bytes() {
        let long = "a".repeat(64);
        let ask = |blocks: Value| {
            json!({"model":"m","messages":[
                {"role":"user","content":"hi"},
                {"role":"assistant","content":blocks},
                {"role":"user","content":[{"type":"tool_result","tool_use_id":"call_1","content":"ok"}]}
            ],"stream":true})
        };
        let mine = ask(json!([
            {"type":"thinking","thinking":"t","signature":long},
            {"type":"redacted_thinking","data":"x"},
            {"type":"mcp_tool_use","id":"mcptoolu_1","name":"n","input":{}},
            {"type":"tool_use","id":"call_1","name":"n","input":{"type":"thinking"}}
        ]));
        for account in [true, false] {
            let body = Body::from(&mine);
            assert!(
                rewrite_body(&body, "m", account).is_empty(),
                "all of it can be Anthropic's"
            );
        }
        for foreign in [
            json!({"type":"thinking","thinking":"t","signature":"a".repeat(63)}),
            json!({"type":"thinking","thinking":"t","signature":""}),
            json!({"signature":format!("openai:{long}"),"thinking":"t","type":"thinking"}),
            json!({"type":"thinking","thinking":"t"}),
            json!({"type":"mcp_tool_use","id":"call_9","name":"n","input":{}}),
            json!({"type":"mcp_tool_result","tool_use_id":"call_9","content":[]}),
        ] {
            let call = json!({"type":"tool_use","id":"call_1","name":"n","input":{}});
            let body = Body::from(&ask(json!([foreign, call])));
            for account in [true, false] {
                let sent = applied(&body, &rewrite_body(&body, "m", account));
                assert_eq!(sent, ask(json!([call])), "{foreign}");
            }
            let alone = Body::from(&ask(json!([foreign])));
            let sent = applied(&alone, &rewrite_body(&alone, "m", true));
            assert_eq!(
                sent["messages"][1]["content"][0]["type"], "text",
                "never empty"
            );
        }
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
    fn large(model: &str) -> (Body, Bytes) {
        let turns: Vec<Value> = (0..500)
            .map(|n| {
                let role = if n % 2 == 0 { "user" } else { "assistant" };
                json!({ "role": role, "content": [{ "type": "text", "text": format!("{n}: {}", "x".repeat(1000)) }] })
            })
            .collect();
        let raw =
            Bytes::from(json!({ "model": model, "stream": true, "messages": turns }).to_string());
        assert!(raw.len() > 500_000);
        (Body::read(raw.clone()).unwrap(), raw)
    }

    fn sent(parsed: &Body, raw: &Bytes, model: &str) -> Upstream {
        let headers = http::HeaderMap::new();
        let access = Access::new(None, Credential::Session);
        prepare(
            HeaderPolicy::Passthrough,
            &Outbound {
                method: &Method::POST,
                path_and_query: "/v1/messages",
                headers: &headers,
                body: Some(parsed),
                raw_body: raw,
                account: "session",
                access: &access,
                model,
                one_million: false,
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
        let mut expected = parsed.tree().unwrap().clone();
        expected["model"] = json!("claude-opus-5");
        assert_eq!(
            changed.body,
            Bytes::from(expected.to_string()),
            "the client's bytes with the model edited in place"
        );
        assert_eq!(
            changed.headers["content-length"].to_str().unwrap(),
            changed.body.len().to_string()
        );
    }
}
