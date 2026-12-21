//! Anthropic: a subscription login (the session's own, or another account's read from its
//! store) in front of `api.anthropic.com`. Passthrough with rewrites, never an allowlist: one
//! that dropped `anthropic-beta` once broke thinking binding.
//!
//! One account is one OAuth lineage with exactly one refresher; a 401 here means the token
//! rotated under the request, so the verdict is [`Verdict::Reauth`], not a penalty.

mod billing;
mod catalog;
mod classify;
pub(crate) mod launch;
mod prepare;
mod quota;
mod usage;

pub use billing::plan_name;
pub(crate) use classify::classify as classify_reply;
pub use launch::{HIJACK_KEYS, build_plain_env, build_profile_env};
pub use prepare::{CONTEXT_1M_BETA, OAUTH_BETA, THINKING_BINDING_BETA};
pub use quota::{FIVE_HOUR, RESET, STATUS, WEEKLY, WEEKLY_RESET};

use http::HeaderMap;
use serde_json::Value;

use super::{
    AuthKind, AuthScheme, Billing, Caps, Credential, Driver, HeaderPolicy, Isolation, ModelEntry,
    Outbound, PollFailure, ProviderId, Reading, Refresher, Reply, SignIn, Thinking, Unsupported,
    Upstream, Verdict, Window,
};

/// Where the Messages API is.
pub const API_BASE: &str = "https://api.anthropic.com";
/// The usage endpoint a subscription login can read.
pub const USAGE_URL: &str = "https://api.anthropic.com/api/oauth/usage";
/// The models list a subscription login can read.
pub const MODELS_URL: &str = "https://api.anthropic.com/v1/models";

static AUTH: [AuthScheme; 1] = [AuthScheme {
    kind: AuthKind::OAuthLineage,
    sign_in: &[SignIn::ClaudeCodeBrowser],
    isolation: Isolation::PerDir {
        env: "CLAUDE_CONFIG_DIR",
    },
    refresher: Refresher::Zclaude,
    syncs: false,
    enabled: true,
}];

pub struct Anthropic;

impl Driver for Anthropic {
    fn id(&self) -> ProviderId {
        ProviderId::Anthropic
    }

    fn auth(&self) -> &'static [AuthScheme] {
        &AUTH
    }

    fn label(&self) -> &'static str {
        "Anthropic"
    }

    fn describe(&self) -> (&'static str, &'static str) {
        (
            "An Anthropic account",
            "Claude subscription or Console billing, signed in through Claude Code",
        )
    }

    fn header_policy(&self) -> HeaderPolicy {
        HeaderPolicy::Passthrough
    }

    fn prepare(&self, out: &Outbound<'_>) -> Result<Upstream, Unsupported> {
        Ok(prepare::prepare(self.header_policy(), out))
    }

    fn observe(&self, headers: &HeaderMap, _now_ms: f64) -> Vec<Window> {
        quota::windows(headers)
    }

    fn classify(&self, reply: &Reply<'_>) -> Verdict {
        classify::classify(reply)
    }

    fn billing(&self, declared: &Value) -> Billing {
        billing::billing(declared)
    }

    fn plan(&self, billing: &Billing) -> Option<&'static str> {
        match billing {
            Billing::Subscription { weight } => Some(plan_name(*weight)),
            _ => None,
        }
    }

    fn caps(&self, model: &ModelEntry) -> Caps {
        Caps {
            messages_native: true,
            tools: true,
            thinking: Thinking::Signed,
            cache_control: true,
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
        catalog::list(endpoint.unwrap_or(MODELS_URL), credential)
    }

    fn poll(
        &self,
        endpoint: Option<&str>,
        credential: &Credential,
    ) -> Result<Reading, PollFailure> {
        usage::poll(endpoint.unwrap_or(USAGE_URL), credential)
    }

    fn launch_env(&self, declared: &Value) -> Option<Vec<(String, String)>> {
        Some(launch::env(declared))
    }
}
