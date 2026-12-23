//! xAI: a reference driver, off until an owner has an account to prove it on. A key pays per
//! token against Chat Completions through the shared translator. docs.grok.com documents
//! `https://api.grok.com/v1` (checked 21 Dec 2026: bearer auth, `POST /v1/chat/completions`
//! as the stateless predecessor of the Responses API, `max_tokens` deprecated for
//! `max_completion_tokens`); the older `api.x.ai` host is not what the docs name any more.
//! The docs list no rate-limit headers and a single 429, so there is no passive quota and
//! backoff is reactive (see [`classify`]).

mod classify;

use serde_json::Value;

use super::translate::openai_chat::OpenAiChat;
use super::{
    AuthKind, AuthScheme, Billing, Caps, Credential, Driver, HeaderPolicy, Isolation, ModelEntry,
    Outbound, ProviderId, Refresher, Reply, SignIn, Thinking, Translator, Unsupported, Upstream,
    Verdict, chat,
};

/// Where Chat Completions is, absent an override.
pub const API_BASE: &str = "https://api.grok.com/v1";
/// The model list (a documented section of the API reference; its path is the OpenAI-compatible one).
pub const MODELS_URL: &str = "https://api.grok.com/v1/models";

static AUTH: [AuthScheme; 1] = [AuthScheme {
    kind: AuthKind::ApiKey,
    sign_in: &[SignIn::PasteKey, SignIn::EnvKey("XAI_API_KEY")],
    isolation: Isolation::PerProcessEnv,
    refresher: Refresher::Nobody,
    syncs: true,
    enabled: false,
}];

pub struct Xai;

impl Driver for Xai {
    fn id(&self) -> ProviderId {
        ProviderId::Xai
    }

    fn auth(&self) -> &'static [AuthScheme] {
        &AUTH
    }

    fn label(&self) -> &'static str {
        "xAI"
    }

    fn describe(&self) -> (&'static str, &'static str) {
        (
            "An xAI API key",
            "Grok models through api.grok.com, paid per token under a daily budget; not yet available",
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
        let up = prepared(&Xai, &request(), "grok-4.7", &[]).unwrap();
        assert!(up.translated);
        assert_eq!(up.url, "https://api.grok.com/v1/chat/completions");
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
                "user-agent"
            ],
            "{:?}",
            got.headers
        );
        let value = |k: &str| got.seen.header(k).unwrap().to_owned();
        assert_eq!(value("authorization"), "Bearer sk-test-key");
        assert_eq!(value("user-agent"), "zclaude-router");
        assert_eq!(value("accept"), "text/event-stream");
        assert_eq!(got.body["model"], "grok-4.7");
        assert_eq!(got.body["max_completion_tokens"], 64);
        assert!(got.body.get("max_tokens").is_none());
        assert_eq!(got.body["stream_options"]["include_usage"], true);
        assert_eq!(got.body["messages"][0]["role"], "system");
        assert_eq!(
            got.body["messages"][0]["content"], "You are Claude Code",
            "no attribution text"
        );
        assert_eq!(got.body["tools"][0]["function"]["name"], "Bash");
    }

    #[test]
    fn what_chat_completions_cannot_take_is_refused_not_dropped() {
        let driver = Xai;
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
        let budget = |d: serde_json::Value| match Xai.billing(&d) {
            Billing::Metered { daily_budget_usd } => daily_budget_usd,
            other => panic!("{other:?}"),
        };
        assert!((budget(serde_json::json!({"dailyBudgetUsd": 5.5})) - 5.5).abs() < 1e-9);
        assert!(
            budget(serde_json::json!({})).abs() < 1e-9,
            "no budget, never spent"
        );
        for scheme in Xai.auth() {
            assert!(!scheme.enabled, "a reference: account add refuses it");
        }
    }
}
