//! What an ACP agent can do. It says so itself when it starts, and nothing else here claims it.

use serde_json::Value;

/// What an agent can do, as `initialize` says of it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Skills(u8);

impl Skills {
    /// It can `session/load` a session it kept.
    pub const LOAD: Self = Self(1 << 0);
    /// It takes image blocks in a prompt.
    pub const IMAGES: Self = Self(1 << 1);
    /// It connects HTTP MCP servers a client passes; without it only stdio ones are.
    pub const HTTP_MCP: Self = Self(1 << 2);
    /// It takes a system text beside its own, appended.
    pub const SYSTEM_PROMPT: Self = Self(1 << 3);
    /// It takes whole files in a prompt.
    pub const FILES: Self = Self(1 << 4);

    /// What each is called in the answer to `initialize`, under `agentCapabilities`.
    const SAID: [(&str, Self); 5] = [
        ("/loadSession", Self::LOAD),
        ("/promptCapabilities/image", Self::IMAGES),
        ("/promptCapabilities/embeddedContext", Self::FILES),
        ("/mcpCapabilities/http", Self::HTTP_MCP),
        ("/sessionCapabilities/systemPrompt", Self::SYSTEM_PROMPT),
    ];

    /// The skills in an agent's answer to `initialize`.
    #[must_use]
    pub fn said(answer: &Value) -> Self {
        let can = answer.get("agentCapabilities").unwrap_or(&Value::Null);
        let is_said = |at: &str| can.pointer(at) == Some(&Value::Bool(true));
        let has = Self::SAID.iter().filter(|(at, _)| is_said(at));
        Self(has.fold(0, |all, (_, skill)| all | skill.0))
    }

    #[must_use]
    pub const fn has(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }
}
