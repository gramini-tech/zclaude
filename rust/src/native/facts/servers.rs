//! The MCP servers and how each stands.

use serde_json::{Value, json};

use super::{Fact, Here, differs, words};
use crate::native::mcp::McpError;

pub struct Servers;

/// A server that nobody needs is no news to the person at the end of each piece of work.
const UNMENTIONED: &str = "Say so to the user only where the work needs that server.";

impl Fact for Servers {
    fn key(&self) -> &'static str {
        "servers"
    }

    fn read(&self, here: &Here<'_>) -> Option<Value> {
        let stands = here.cx.more.stands();
        (!stands.is_empty()).then(|| json!(stands))
    }

    fn first(&self, now: &Value, _: &Here<'_>) -> String {
        let lines: Vec<String> = now
            .as_object()
            .into_iter()
            .flatten()
            .map(|(name, stand)| format!("- {name}: {}", stand.as_str().unwrap_or_default()))
            .collect();
        format!(
            "MCP servers, whose tools `more` finds and uses:\n{}",
            lines.join("\n")
        )
    }

    fn changed(&self, was: &Value, now: &Value, _: &Here<'_>) -> String {
        let (changed, _) = differs(was, now);
        let lines: Vec<String> = changed
            .iter()
            .map(|name| format!("The MCP server {name}: {}.", words(now, name)))
            .collect();
        let sign_in = McpError::SignIn.to_string();
        let is_closed = changed.iter().any(|name| words(now, name) == sign_in);
        let aside = is_closed.then_some(UNMENTIONED);
        let lines = lines.iter().map(String::as_str).chain(aside);
        lines.collect::<Vec<_>>().join("\n")
    }
}
