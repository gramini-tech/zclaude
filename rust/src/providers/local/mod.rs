//! A server of the owner's own that speaks Anthropic's Messages API (vLLM, llama.cpp, an
//! Anthropic-compatible gateway). It takes the plain Messages subset; there is no key and no
//! quota, and an unreachable one sits out a minute.

use serde_json::Value;

use super::messages::{self, Dialect};
use super::{
    AuthKind, AuthScheme, Billing, Caps, Driver, HeaderPolicy, Isolation, ModelEntry, Outbound,
    ProviderId, Refresher, Reply, SignIn, Thinking, Unsupported, Upstream, Verdict,
};

static AUTH: [AuthScheme; 1] = [AuthScheme {
    kind: AuthKind::NoAuth,
    sign_in: &[SignIn::Nothing],
    isolation: Isolation::PerProcessEnv,
    refresher: Refresher::Nobody,
    syncs: false,
    enabled: true,
}];

pub struct Local;

impl Driver for Local {
    fn id(&self) -> ProviderId {
        ProviderId::Local
    }

    fn auth(&self) -> &'static [AuthScheme] {
        &AUTH
    }

    fn label(&self) -> &'static str {
        "Local model server"
    }

    fn describe(&self) -> (&'static str, &'static str) {
        (
            "A model server of your own (vLLM)",
            "on your LAN or VPN; takes sonnet- and haiku-class work through the router, never the main agent",
        )
    }

    fn header_policy(&self) -> HeaderPolicy {
        HeaderPolicy::Passthrough
    }

    /// The server's URL is the account's endpoint; without one there is nowhere to send it.
    fn prepare(&self, out: &Outbound<'_>) -> Result<Upstream, Unsupported> {
        let Some(base) = out.access.endpoint.as_deref() else {
            return Err(Unsupported(format!("{} has no URL", out.account)));
        };
        Ok(messages::prepare(
            self.header_policy(),
            Dialect::Plain,
            base,
            out,
        ))
    }

    /// Every refusal moves on: an unreachable server or a 5xx sits out a minute, any other
    /// answer unpenalised.
    fn classify(&self, reply: &Reply<'_>) -> Verdict {
        messages::alternate(reply, false).unwrap_or(Verdict::Serve)
    }

    fn billing(&self, _declared: &Value) -> Billing {
        Billing::Unmetered
    }

    fn caps(&self, model: &ModelEntry) -> Caps {
        Caps {
            messages_native: true,
            tools: true,
            thinking: Thinking::None,
            cache_control: false,
            images: false,
            context_window: model.context_window,
            max_output: model.max_output,
        }
    }
}
