//! What Z.ai is sent of a Claude Code request: only the headers its API needs, and a body
//! without the two things it rejects or reads as prompt text (the attribution block, a
//! `thinking: disabled` on a model that always thinks).

use serde_json::Value;

use crate::providers::messages::{self, Dialect};
use crate::providers::{HeaderPolicy, Outbound, Upstream, wire};

/// The client's headers Z.ai receives; everything else (`anthropic-beta`, `user-agent`,
/// `x-app`, `x-stainless-*`, `anthropic-dangerous-direct-browser-access`, `x-claude-code-*`)
/// is Claude Code's identity and means nothing to it. The key goes as a bearer and the
/// router announces itself as its own agent.
pub const ALLOWED_HEADERS: &[&str] = &["anthropic-version", "content-type", "accept"];

/// Claude Code's first system block. Anthropic strips it only when unchanged; Z.ai would
/// read it as prompt text.
use crate::providers::wire::BILLING_PREFIX;

/// The first system entry, removed when it is the attribution block. A system prompt of
/// one string loses its first line the same way.
fn strip_billing_block(body: &mut Value) {
    let Some(system) = body.get_mut("system") else {
        return;
    };
    match system {
        Value::Array(blocks) => {
            let first_is_billing = blocks
                .first()
                .and_then(|b| b.get("text"))
                .and_then(Value::as_str)
                .is_some_and(|t| t.trim_start().starts_with(BILLING_PREFIX));
            if first_is_billing {
                blocks.remove(0);
            }
            if blocks.is_empty() {
                body.as_object_mut().map(|o| o.remove("system"));
            }
        }
        Value::String(text) if text.trim_start().starts_with(BILLING_PREFIX) => {
            let rest = text
                .split_once('\n')
                .map_or("", |(_, rest)| rest)
                .to_owned();
            if rest.trim().is_empty() {
                body.as_object_mut().map(|o| o.remove("system"));
            } else {
                *text = rest;
            }
        }
        _ => {}
    }
}

/// GLM-5.3 and later always think: `thinking: {type: "disabled"}` is a 400 (code 1210), so
/// the field is dropped and the model does what it always does.
fn always_thinks(model: &str) -> bool {
    let lower = model.trim().to_ascii_lowercase();
    let Some(rest) = lower.strip_prefix("glm-") else {
        return false;
    };
    let mut numbers = rest
        .split(|c: char| !c.is_ascii_digit())
        .filter(|p| !p.is_empty())
        .map(|p| p.parse::<u64>().unwrap_or(0));
    let (major, minor) = (numbers.next().unwrap_or(0), numbers.next().unwrap_or(0));
    (major, minor) >= (5, 3)
}

fn drop_disabled_thinking(body: &mut Value, model: &str) {
    let disabled = body.pointer("/thinking/type").and_then(Value::as_str) == Some("disabled");
    if disabled && always_thinks(model) {
        body.as_object_mut().map(|o| o.remove("thinking"));
    }
}

pub fn prepare(policy: HeaderPolicy, base: &str, out: &Outbound<'_>) -> Upstream {
    messages::prepare_with(
        policy,
        Dialect::Anthropic,
        base,
        out,
        Some(wire::USER_AGENT),
        |body| {
            strip_billing_block(body);
            drop_disabled_thinking(body, out.model);
        },
    )
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn the_attribution_block_goes_and_real_system_text_stays() {
        let mut body = json!({"system": [
            {"type": "text", "text": "x-anthropic-billing-header: cc_version=2.1.0"},
            {"type": "text", "text": "You are Claude Code"}]});
        strip_billing_block(&mut body);
        assert_eq!(
            body["system"],
            json!([{"type": "text", "text": "You are Claude Code"}])
        );
        let mut later = json!({"system": [
            {"type": "text", "text": "You are Claude Code"},
            {"type": "text", "text": "x-anthropic-billing-header: later"}]});
        strip_billing_block(&mut later);
        assert_eq!(
            later["system"].as_array().unwrap().len(),
            2,
            "only the first block"
        );
        let mut alone =
            json!({"system": [{"type": "text", "text": "x-anthropic-billing-header: a"}]});
        strip_billing_block(&mut alone);
        assert!(alone.get("system").is_none());
        let mut text = json!({"system": "x-anthropic-billing-header: a\nBe brief"});
        strip_billing_block(&mut text);
        assert_eq!(text["system"], "Be brief");
    }

    #[test]
    fn disabled_thinking_goes_from_glm_5_3_on() {
        for (model, dropped) in [
            ("glm-5.3", true),
            ("glm-5.3-flash", true),
            ("GLM-5.10", true),
            ("glm-6", true),
            ("glm-5.2", false),
            ("glm-4.6", false),
            ("glm-5", false),
            ("other-model", false),
        ] {
            let mut body = json!({"thinking": {"type": "disabled"}});
            drop_disabled_thinking(&mut body, model);
            assert_eq!(body.get("thinking").is_none(), dropped, "{model}");
        }
        let mut on = json!({"thinking": {"type": "adaptive"}});
        drop_disabled_thinking(&mut on, "glm-5.4");
        assert!(on.get("thinking").is_some(), "only a disabled field goes");
    }
}
