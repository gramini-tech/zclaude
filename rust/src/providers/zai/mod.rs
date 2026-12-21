//! Z.ai's coding plan: the Messages API behind `api.z.ai/api/anthropic`, a key minted by the
//! owner's sign-in. The key goes upstream as a bearer token; GLM models are chosen by selector
//! (`latest`, `latest:fast`) from the catalogue.

mod catalog;
mod launch;
mod usage;

pub use catalog::{parse_published_contexts, published_contexts};

use serde_json::Value;

use super::messages::{self, Dialect};
use super::{
    AuthKind, AuthScheme, Billing, Caps, Credential, Driver, HeaderPolicy, Isolation, ModelEntry,
    Outbound, PollFailure, ProviderId, Reading, Refresher, Reply, SignIn, Thinking, Unsupported,
    Upstream, Verdict,
};
use crate::model::env::Env;

/// Where Z.ai's Anthropic-compatible API is, absent an override.
pub const API_BASE: &str = "https://api.z.ai/api/anthropic";
/// Where Z.ai publishes each model's context window (a markdown table).
pub const DOCS_URL: &str = "https://docs.z.ai/guides/overview/overview.md";

/// Z.ai's Anthropic-compatible endpoint (`ZCLAUDE_ANTHROPIC_BASE_URL`, else under `ZCLAUDE_BASE_URL`).
#[must_use]
pub fn anthropic_base(env: &Env) -> String {
    env.pick("ZCLAUDE_ANTHROPIC_BASE_URL").map_or_else(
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

    /// The client's headers pass as they do today (the key replaces its login). An allowlist
    /// is the plan's later step; it changes what Z.ai receives.
    fn header_policy(&self) -> HeaderPolicy {
        HeaderPolicy::Passthrough
    }

    fn prepare(&self, out: &Outbound<'_>) -> Result<Upstream, Unsupported> {
        Ok(messages::prepare(
            self.header_policy(),
            Dialect::Anthropic,
            API_BASE,
            out,
        ))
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

    fn catalog(
        &self,
        endpoint: Option<&str>,
        credential: &Credential,
    ) -> Result<Vec<ModelEntry>, String> {
        let Some(url) = endpoint else {
            return Err("no Z.ai models URL".into());
        };
        catalog::list(url, credential)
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

    #[test]
    fn the_zai_endpoint_follows_the_base_override() {
        assert_eq!(
            anthropic_base(&Env::default()),
            "https://api.z.ai/api/anthropic"
        );
        let env = Env::from_pairs([("ZCLAUDE_BASE_URL", "http://h:1//")]);
        assert_eq!(anthropic_base(&env), "http://h:1/api/anthropic");
    }
}
