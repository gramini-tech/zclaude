//! `OpenAI`: a reference driver, off until an owner has an account to prove it on. A key
//! pays per token against `api.openai.com` Chat Completions through the shared translator
//! (the Responses API is the later step: it is what Codex's subscription login speaks, and
//! it has no translator yet). The contract needed no change to hold it.
//!
//! Two auth schemes are declared, both disabled so `account add` keeps refusing them:
//! - a pasted API key, billed per token under a daily budget, whose reply headers
//!   (`x-ratelimit-*`) report requests and tokens left;
//! - Codex's Sign in with `ChatGPT`, a subscription whose refresh token rotates and is
//!   single-use (so exactly one refresher, as Anthropic's), whose replies carry the
//!   five-hour and weekly windows in `x-codex-*` headers.
//!
//! `OpenAI-Organization` and `OpenAI-Project` are declared by the profile as extra headers.

mod classify;
mod quota;

use http::HeaderMap;
use serde_json::Value;

use super::translate::openai_chat::OpenAiChat;
use super::{
    AuthKind, AuthScheme, Billing, Caps, Credential, Driver, HeaderPolicy, Isolation, ModelEntry,
    Outbound, ProviderId, Refresher, Reply, SignIn, Thinking, Translator, Unsupported, Upstream,
    Verdict, Window, chat,
};

/// Where Chat Completions is, absent an override.
pub const API_BASE: &str = "https://api.openai.com/v1";
/// The model list.
pub const MODELS_URL: &str = "https://api.openai.com/v1/models";
/// The Responses API, which Codex's login speaks. Not served yet: no translator.
pub const RESPONSES_URL: &str = "https://api.openai.com/v1/responses";

static AUTH: [AuthScheme; 2] = [
    AuthScheme {
        kind: AuthKind::ApiKey,
        sign_in: &[SignIn::PasteKey, SignIn::EnvKey("OPENAI_API_KEY")],
        isolation: Isolation::PerProcessEnv,
        refresher: Refresher::Nobody,
        syncs: true,
        enabled: false,
    },
    AuthScheme {
        kind: AuthKind::SubscriptionOAuth,
        sign_in: &[SignIn::BrowserPkce],
        isolation: Isolation::PerDir { env: "CODEX_HOME" },
        refresher: Refresher::Zclaude,
        syncs: false,
        enabled: false,
    },
];

pub struct OpenAi;

impl Driver for OpenAi {
    fn id(&self) -> ProviderId {
        ProviderId::OpenAi
    }

    fn auth(&self) -> &'static [AuthScheme] {
        &AUTH
    }

    fn label(&self) -> &'static str {
        "OpenAI"
    }

    fn describe(&self) -> (&'static str, &'static str) {
        (
            "An OpenAI API key",
            "GPT models through api.openai.com, paid per token under a daily budget; not yet available",
        )
    }

    fn header_policy(&self) -> HeaderPolicy {
        HeaderPolicy::Allow(chat::ALLOWED_HEADERS)
    }

    fn prepare(&self, out: &Outbound<'_>) -> Result<Upstream, Unsupported> {
        chat::prepare(out, API_BASE, self.header_policy())
    }

    fn translator(&self) -> Option<&dyn Translator> {
        Some(&OpenAiChat)
    }

    fn observe(&self, headers: &HeaderMap, now_ms: f64) -> Vec<Window> {
        let mut windows = quota::codex_windows(headers, now_ms);
        windows.extend(quota::rate_limit_windows(headers, now_ms));
        windows
    }

    fn classify(&self, reply: &Reply<'_>) -> Verdict {
        classify::classify(reply)
    }

    fn billing(&self, declared: &Value) -> Billing {
        chat::metered(declared)
    }

    fn caps(&self, model: &ModelEntry) -> Caps {
        Caps {
            messages_native: false,
            tools: true,
            thinking: Thinking::None,
            cache_control: false,
            images: true,
            context_window: model.context_window,
            max_output: model.max_output,
        }
    }

    fn catalog(
        &self,
        endpoint: Option<&str>,
        credential: &Credential,
    ) -> Result<Vec<ModelEntry>, String> {
        chat::list_models(endpoint.unwrap_or(MODELS_URL), credential)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::chat::testkit::{deliver, prepared};

    fn request() -> serde_json::Value {
        serde_json::json!({
            "model": "claude-opus-5", "max_tokens": 64, "stream": true,
            "system": [
                {"type": "text", "text": "x-anthropic-billing-header: cc_version=2.1.0"},
                {"type": "text", "text": "You are Claude Code"}],
            "tools": [{"name": "Bash", "description": "run", "input_schema": {"type": "object"}}],
            "messages": [{"role": "user", "content": "hi"}]
        })
    }

    #[test]
    fn the_request_arrives_as_chat_completions_with_only_the_allowed_headers() {
        let up = prepared(
            &OpenAi,
            &request(),
            "gpt-6.2-sol",
            &[
                ("OpenAI-Organization".to_owned(), "org-1".to_owned()),
                ("OpenAI-Project".to_owned(), "proj-1".to_owned()),
            ],
        )
        .unwrap();
        assert!(up.translated);
        assert_eq!(up.url, "https://api.openai.com/v1/chat/completions");
        let got = deliver(&up);
        assert_eq!(got.seen.method, "POST");
        assert_eq!(got.seen.path(), "/v1/chat/completions");
        let names: Vec<&str> = got.headers.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(
            names,
            [
                "accept",
                "accept-encoding",
                "authorization",
                "content-type",
                "openai-organization",
                "openai-project",
                "user-agent"
            ],
            "{:?}",
            got.headers
        );
        let value = |k: &str| got.seen.header(k).unwrap().to_owned();
        assert_eq!(value("authorization"), "Bearer sk-test-key");
        assert_eq!(value("user-agent"), "zclaude-router");
        assert_eq!(value("accept"), "text/event-stream");
        assert_eq!(got.body["model"], "gpt-6.2-sol");
        assert_eq!(got.body["max_completion_tokens"], 64);
        assert!(got.body.get("max_tokens").is_none());
        assert_eq!(got.body["stream_options"]["include_usage"], true);
        assert_eq!(got.body["messages"][0]["role"], "system");
        assert_eq!(
            got.body["messages"][0]["content"], "You are Claude Code",
            "no attribution text"
        );
        assert_eq!(got.body["tools"][0]["function"]["name"], "Bash");
        assert_eq!(value("openai-organization"), "org-1");
        assert_eq!(value("openai-project"), "proj-1");
    }

    #[test]
    fn what_chat_completions_cannot_take_is_refused_not_dropped() {
        let driver = OpenAi;
        let responses = {
            let headers = http::HeaderMap::new();
            let body = request();
            let raw = bytes::Bytes::new();
            driver.prepare(&Outbound {
                method: &http::Method::POST,
                path_and_query: "/v1/messages",
                headers: &headers,
                body: Some(&crate::providers::body::Body::from(&body)),
                raw_body: &raw,
                account: "roomy",
                endpoint: Some("https://example.test/v1/responses"),
                model: "m",
                one_million: false,
                credential: &Credential::Secret("k".into()),
                extra_headers: &[],
            })
        };
        assert!(responses.unwrap_err().0.contains("Responses API"));
        let none = {
            let headers = http::HeaderMap::new();
            let body = request();
            let raw = bytes::Bytes::new();
            driver.prepare(&Outbound {
                method: &http::Method::POST,
                path_and_query: "/v1/messages",
                headers: &headers,
                body: Some(&crate::providers::body::Body::from(&body)),
                raw_body: &raw,
                account: "roomy",
                endpoint: None,
                model: "m",
                one_million: false,
                credential: &Credential::None,
                extra_headers: &[],
            })
        };
        assert!(none.unwrap_err().0.contains("no API key"));
    }

    #[test]
    fn a_key_is_paid_per_token_under_a_declared_budget() {
        let budget = |d: serde_json::Value| match OpenAi.billing(&d) {
            Billing::Metered { daily_budget_usd } => daily_budget_usd,
            other => panic!("{other:?}"),
        };
        assert!((budget(serde_json::json!({"dailyBudgetUsd": 5.5})) - 5.5).abs() < 1e-9);
        assert!(
            budget(serde_json::json!({})).abs() < 1e-9,
            "no budget, never spent"
        );
        for scheme in OpenAi.auth() {
            assert!(!scheme.enabled, "a reference: account add refuses it");
        }
    }
}
