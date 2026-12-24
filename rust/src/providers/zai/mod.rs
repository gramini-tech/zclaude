//! Z.ai's coding plan: the Messages API behind `api.z.ai/api/anthropic`, a key minted by the
//! owner's sign-in. The key goes upstream as a bearer token; GLM models are chosen by selector
//! (`latest`, `latest:fast`) from the catalogue. Headers are an allowlist; the body loses the
//! attribution block and a `thinking: disabled` the newer models answer with a 400.

mod catalog;
mod launch;
mod prepare;
mod usage;

pub use catalog::{parse_published_contexts, published_contexts};
pub use prepare::ALLOWED_HEADERS;

use serde_json::Value;

use super::messages;
use super::{
    Access, AuthKind, AuthScheme, Billing, Caps, Credential, Driver, HeaderPolicy, Isolation,
    ModelEntry, Outbound, PollFailure, ProviderId, Reading, Refresher, Reply, SignIn, Thinking,
    Unsupported, Upstream, Verdict,
};
use crate::model::env::Env;

/// Where Z.ai's Anthropic-compatible API is, absent an override.
pub const API_BASE: &str = "https://api.z.ai/api/anthropic";
/// Where Z.ai publishes each model's context window (a markdown table).
/// Where a plan's keys are listed.
pub const KEYS_PAGE: &str = "https://z.ai/manage-apikey/apikey-list";
pub const DOCS_URL: &str = "https://docs.z.ai/guides/overview/overview.md";

/// Z.ai's Anthropic-compatible endpoint (`CDECK_ANTHROPIC_BASE_URL`, else under `CDECK_BASE_URL`).
#[must_use]
pub fn anthropic_base(env: &Env) -> String {
    env.pick("CDECK_ANTHROPIC_BASE_URL").map_or_else(
        || format!("{}/api/anthropic", env.zai_api_base()),
        str::to_owned,
    )
}

/// The quota endpoint, under the environment's Z.ai base.
#[must_use]
pub fn quota_url(env: &Env) -> String {
    format!("{}/api/monitor/usage/quota/limit", env.zai_api_base())
}

/// The model list, under the environment's Z.ai base.
#[must_use]
pub fn models_url(env: &Env) -> String {
    format!("{}/api/coding/paas/v4/models", env.zai_api_base())
}

static AUTH: [AuthScheme; 1] = [AuthScheme {
    kind: AuthKind::MintedKey,
    sign_in: &[SignIn::BrowserPkce, SignIn::PasteKey],
    isolation: Isolation::PerProcessEnv,
    refresher: Refresher::Nobody,
    syncs: true,
    enabled: true,
}];

pub struct Zai;

impl Driver for Zai {
    fn id(&self) -> ProviderId {
        ProviderId::Zai
    }

    fn auth(&self) -> &'static [AuthScheme] {
        &AUTH
    }

    fn label(&self) -> &'static str {
        "Z.ai"
    }

    fn describe(&self) -> (&'static str, &'static str) {
        (
            "A Z.ai GLM Coding Plan",
            "GLM models through api.z.ai, signed in through your browser",
        )
    }

    fn keys_page(&self) -> Option<&'static str> {
        Some(KEYS_PAGE)
    }

    /// An allowlist: Claude Code's identity headers mean nothing to Z.ai and only fingerprint
    /// the client.
    fn header_policy(&self) -> HeaderPolicy {
        HeaderPolicy::Allow(ALLOWED_HEADERS)
    }

    fn prepare(&self, out: &Outbound<'_>) -> Result<Upstream, Unsupported> {
        Ok(prepare::prepare(self.header_policy(), API_BASE, out))
    }

    /// Anything but an answer or a quota refusal moves on; a 429 follows Anthropic's rules,
    /// which Z.ai's quota mirrors.
    fn classify(&self, reply: &Reply<'_>) -> Verdict {
        messages::alternate(reply, true).unwrap_or_else(|| super::anthropic::classify_reply(reply))
    }

    fn billing(&self, _declared: &Value) -> Billing {
        Billing::Subscription { weight: 1.0 }
    }

    fn caps(&self, model: &ModelEntry) -> Caps {
        Caps {
            messages_native: true,
            tools: true,
            thinking: Thinking::Plain,
            cache_control: false,
            images: false,
            context_window: model.context_window,
            max_output: model.max_output,
        }
    }

    fn catalog(&self, at: &Access) -> Result<Vec<ModelEntry>, String> {
        let Some(url) = &at.endpoint else {
            return Err("no Z.ai models URL".into());
        };
        catalog::list(url, &at.credential)
    }

    fn poll(
        &self,
        endpoint: Option<&str>,
        credential: &Credential,
    ) -> Result<Reading, PollFailure> {
        let Some(url) = endpoint else {
            return Err(PollFailure::new("unknown"));
        };
        usage::poll(url, credential)
    }

    fn launch_env(&self, declared: &Value) -> Option<Vec<(String, String)>> {
        Some(launch::env(declared))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::wire;

    #[test]
    fn the_zai_endpoint_follows_the_base_override() {
        assert_eq!(
            anthropic_base(&Env::default()),
            "https://api.z.ai/api/anthropic"
        );
        let env = Env::from_pairs([("CDECK_BASE_URL", "http://h:1//")]);
        assert_eq!(anthropic_base(&env), "http://h:1/api/anthropic");
    }

    #[test]
    fn z_ai_receives_only_what_the_allowlist_and_its_rules_leave() {
        use crate::providers::chat::testkit::{deliver, prepared};
        let body = serde_json::json!({
            "model": "claude-opus-5", "max_tokens": 8, "stream": true,
            "thinking": {"type": "disabled"},
            "system": [
                {"type": "text", "text": "x-anthropic-billing-header: cc_version=2.1.0"},
                {"type": "text", "text": "You are Claude Code"}],
            "messages": [{"role": "user", "content": "hi"}]
        });
        let up = prepared(&Zai, &body, "glm-5.4", &[]).unwrap();
        assert_eq!(
            up.url,
            "https://api.z.ai/api/anthropic/v1/messages?beta=true"
        );
        let got = deliver(&up);
        let names: Vec<&str> = got.headers.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(
            names,
            [
                "accept",
                "accept-encoding",
                "anthropic-version",
                "authorization",
                "content-type",
                "user-agent"
            ],
            "{:?}",
            got.headers
        );
        let value = |k: &str| got.seen.header(k).unwrap().to_owned();
        assert_eq!(value("authorization"), "Bearer sk-test-key");
        assert_eq!(value("user-agent"), wire::USER_AGENT);
        assert_eq!(value("anthropic-version"), "2023-06-01");
        assert_eq!(got.body["model"], "glm-5.4");
        assert!(
            got.body.get("thinking").is_none(),
            "a disabled thinking is a 400 on glm-5.4"
        );
        assert_eq!(got.body["system"].as_array().unwrap().len(), 1);
        assert_eq!(got.body["system"][0]["text"], "You are Claude Code");
        // An older model keeps the field it accepts.
        let old = prepared(&Zai, &body, "glm-5.2", &[]).unwrap();
        assert_eq!(deliver(&old).body["thinking"]["type"], "disabled");
    }
}
