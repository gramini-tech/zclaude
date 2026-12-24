//! Which blocks of a conversation Anthropic wrote. It refuses a request with thinking that it did
//! not sign, or with an MCP call that it did not make, and a conversation has those after a turn
//! on another provider: GLM signs its thinking with fewer than 64 characters (every one of 15,460
//! signatures of Claude's was longer, Dec 2026), and thinking that we translate is marked
//! `<provider>:`, which no base64 holds.

use serde_json::{Value, json};

const SIGNATURE_MIN: usize = 64;

/// What of a block says who wrote it, in whichever order it is read.
#[derive(Debug, Clone, Copy, Default)]
pub struct Origin {
    kind: Kind,
    pub signed: bool,
    pub mcp: bool,
}

#[derive(Debug, Clone, Copy, Default)]
enum Kind {
    Thinking,
    Mcp,
    #[default]
    Other,
}

impl Origin {
    pub fn set_kind(&mut self, kind: &str) {
        self.kind = match kind {
            "thinking" => Kind::Thinking,
            "mcp_tool_use" | "mcp_tool_result" => Kind::Mcp,
            _ => Kind::Other,
        };
    }

    #[must_use]
    pub const fn is_foreign(self) -> bool {
        match self.kind {
            Kind::Thinking => !self.signed,
            Kind::Mcp => !self.mcp,
            Kind::Other => false,
        }
    }

    fn of(block: &Value) -> Self {
        let text = |key: &str| block.get(key).and_then(Value::as_str);
        let mut origin = Self {
            signed: text("signature").is_some_and(is_signature),
            mcp: text("id").or(text("tool_use_id")).is_some_and(is_mcp_call),
            ..Self::default()
        };
        origin.set_kind(text("type").unwrap_or_default());
        origin
    }
}

/// Whether Anthropic can have made this signature.
#[must_use]
pub fn is_signature(signature: &str) -> bool {
    signature.len() >= SIGNATURE_MIN && !signature.contains(':')
}

/// Whether this names an MCP call that Anthropic made.
#[must_use]
pub fn is_mcp_call(id: &str) -> bool {
    id.starts_with("mcptoolu_")
}

/// Take out every block of `messages` that Anthropic did not write. A message is never left empty,
/// which is refused too.
pub fn drop_foreign(messages: &mut Value) {
    for message in messages.as_array_mut().into_iter().flatten() {
        let Some(content) = message.get_mut("content").and_then(Value::as_array_mut) else {
            continue;
        };
        let before = content.len();
        content.retain(|block| !Origin::of(block).is_foreign());
        if content.is_empty() && before > 0 {
            content.push(json!({ "type": "text", "text": "(nothing was said)" }));
        }
    }
}

/// Whether a message holds such a block.
#[cfg(test)]
pub fn has_foreign(messages: &Value) -> bool {
    let blocks = |m: &Value| m.get("content").and_then(Value::as_array).cloned();
    let mut all = messages.as_array().into_iter().flatten().filter_map(blocks);
    all.any(|blocks| blocks.iter().any(|b| Origin::of(b).is_foreign()))
}
