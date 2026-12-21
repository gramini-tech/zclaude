//! A provider the contract names and no driver exists for yet: it refuses every call, so a
//! request that names one fails loudly and does not reach another provider's endpoint.

use serde_json::Value;

use super::{
    AuthScheme, Billing, Caps, Driver, HeaderPolicy, ModelEntry, Outbound, ProviderId, Reply,
    Thinking, Unsupported, Upstream, Verdict,
};

pub struct Pending(pub ProviderId);

impl Driver for Pending {
    fn id(&self) -> ProviderId {
        self.0
    }

    fn auth(&self) -> &'static [AuthScheme] {
        &[]
    }

    fn header_policy(&self) -> HeaderPolicy {
        HeaderPolicy::Allow(&[])
    }

    fn prepare(&self, _out: &Outbound<'_>) -> Result<Upstream, Unsupported> {
        Err(Unsupported(format!("{} has no driver yet", self.0)))
    }

    fn classify(&self, _reply: &Reply<'_>) -> Verdict {
        Verdict::Surface
    }

    fn billing(&self, _declared: &Value) -> Billing {
        Billing::Free
    }

    fn caps(&self, model: &ModelEntry) -> Caps {
        Caps {
            messages_native: false,
            tools: false,
            thinking: Thinking::None,
            cache_control: false,
            images: false,
            context_window: model.context_window,
            max_output: model.max_output,
        }
    }
}
