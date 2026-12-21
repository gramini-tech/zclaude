//! The request an Anthropic account or session is sent: the model as normalised, thinking from
//! another organization bound rather than refused, and the betas an account's token needs.

use bytes::Bytes;
use http::Method;
use serde_json::{Value, json};

use super::API_BASE;
use crate::providers::wire;
use crate::providers::{Credential, HeaderPolicy, Outbound, Upstream};

pub const OAUTH_BETA: &str = "oauth-2025-04-20";
pub const CONTEXT_1M_BETA: &str = "context-1m-2025-08-07";
pub const THINKING_BINDING_BETA: &str = "thinking-binding-controls-2026-08-01";

/// The body an account or session is sent (Node's `rewriteBody`): the model as wanted, and
/// for an account, thinking from another organization dropped rather than refused. `None`:
/// send the bytes the client sent.
#[must_use]
pub fn rewrite_body(parsed: &Value, wanted: &str, account: bool) -> Option<Value> {
    let object = parsed.as_object()?;
    let mut next = object.clone();
    let mut changed = false;
    if !wanted.is_empty() && object.get("model").and_then(Value::as_str) != Some(wanted) {
        next.insert("model".into(), wanted.into());
        changed = true;
    }
    if account
        && let Some(Value::Object(thinking)) = next.get("thinking")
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
        next.insert("thinking".into(), Value::Object(bound));
        changed = true;
    }
    changed.then_some(Value::Object(next))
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
    let rewritten = out
        .body
        .and_then(|parsed| rewrite_body(parsed, out.model, account));
    let thinking_bound = rewritten
        .as_ref()
        .or(out.body)
        .and_then(|b| b.pointer("/thinking/block_binding"))
        .is_some_and(|b| !b.is_null() && b != &json!(false));
    let body: Bytes =
        rewritten.map_or_else(|| out.raw_body.clone(), |b| Bytes::from(b.to_string()));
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

    #[test]
    fn rewrites_the_model_and_binds_thinking_as_node_does() {
        let body = json!({"model":"Claude-Opus-5[1m]","thinking":{"type":"adaptive"},"safeguards":{"m":1}});
        let for_session = rewrite_body(&body, "claude-opus-5", false).unwrap();
        assert_eq!(for_session["model"], "claude-opus-5");
        assert!(
            for_session["thinking"].get("block_binding").is_none(),
            "a session's own login is left alone"
        );
        let for_account = rewrite_body(&body, "claude-opus-5", true).unwrap();
        assert_eq!(
            for_account["thinking"]["block_binding"]["prefix_mismatch_behavior"],
            "drop_block"
        );
        assert_eq!(for_account["safeguards"], json!({"m":1}), "never touched");
        let plain = json!({"model":"claude-opus-5"});
        assert!(
            rewrite_body(&plain, "claude-opus-5", false).is_none(),
            "already normalised: the client's bytes go"
        );
        let off = json!({"model":"claude-opus-5","thinking":{"type":"disabled"}});
        assert!(rewrite_body(&off, "claude-opus-5", true).is_none());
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
}
