//! The URLs a usage lookup calls. What each provider answers is its driver's `poll`.

/// The URLs a lookup calls (a field so a test can point them at a local server).
#[derive(Debug, Clone)]
pub struct Endpoints {
    pub anthropic_usage: String,
    pub zai_quota: String,
}

impl Endpoints {
    /// Anthropic's usage endpoint and Z.ai's quota endpoint, the latter under the
    /// environment's Z.ai base.
    #[must_use]
    pub fn live(env: &crate::model::env::Env) -> Self {
        Self {
            anthropic_usage: crate::providers::anthropic::USAGE_URL.to_owned(),
            zai_quota: crate::providers::zai::quota_url(env),
        }
    }
}
