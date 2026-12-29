//! Which servers the settings let a session have: `allowedMcpServers` and `deniedMcpServers`.

use serde_json::{Value, json};

use crate::native::boot::settings::Settings;
use crate::native::mcp::{How, Server};

/// What an entry of either list may name a server by.
const NAME: &str = "serverName";
const COMMAND: &str = "serverCommand";
const ADDRESS: &str = "serverUrl";

pub(super) struct Policy {
    /// `None`: every server is fine.
    allowed: Option<Vec<Value>>,
    denied: Vec<Value>,
}

impl Policy {
    pub(super) fn of(settings: &Settings) -> Self {
        let list = |layers: &mut dyn Iterator<Item = &Value>| {
            let lists: Vec<Value> = layers
                .filter_map(Value::as_array)
                .flatten()
                .cloned()
                .collect();
            lists
        };
        let all = |key: &'static str| {
            settings
                .layers
                .iter()
                .filter_map(move |layer| layer.value.get(key))
        };
        // To refuse is everybody's right, a project's too.
        let denied = list(&mut all("deniedMcpServers"));
        let has_any = all("allowedMcpServers").next().is_some();
        let allowed = has_any.then(|| list(&mut all("allowedMcpServers")));
        Self { allowed, denied }
    }

    pub(super) fn lets(&self, server: &Server) -> bool {
        let is_in = |list: &[Value]| list.iter().any(|entry| is_about(entry, server));
        !is_in(&self.denied) && self.allowed.as_deref().is_none_or(is_in)
    }
}

fn is_about(entry: &Value, server: &Server) -> bool {
    if entry
        .get(NAME)
        .is_some_and(|name| *name == json!(server.name))
    {
        return true;
    }
    match &server.how {
        How::Program { command, args, .. } => {
            let whole: Vec<&String> = std::iter::once(command).chain(args).collect();
            entry.get(COMMAND) == Some(&json!(whole))
        }
        How::Http(http) => {
            let pattern = entry.get(ADDRESS).and_then(Value::as_str);
            pattern.is_some_and(|pattern| fits(pattern, &http.url))
        }
    }
}

/// Whether an address is one of `pattern`, in which `*` is anything.
fn fits(pattern: &str, address: &str) -> bool {
    let mut parts = pattern.split('*');
    let first = parts.next().unwrap_or_default();
    let Some(mut rest) = address.strip_prefix(first) else {
        return false;
    };
    let mut last = None;
    for part in parts {
        if let Some(before) = last.replace(part) {
            let Some((_, after)) = rest.split_once(before) else {
                return false;
            };
            rest = after;
        }
    }
    last.map_or(rest.is_empty(), |end| rest.ends_with(end))
}

#[cfg(test)]
mod tests {
    use super::super::super::settings::{Layer, Level};
    use super::*;

    fn policy(value: Value) -> Policy {
        let layer = Layer {
            level: Level::Project,
            path: "x".into(),
            value,
        };
        Policy::of(&Settings {
            layers: vec![layer],
            trusted: false,
        })
    }

    #[test]
    fn a_server_is_let_in_or_kept_out_by_its_name_command_or_address() {
        let of = |name: &str, entry: Value| Server::of(name, &entry, &|_| None).unwrap();
        let docs = of("docs", json!({"url": "https://a.example/mcp"}));
        let tool = of("tool", json!({"command": "tool", "args": ["-x"]}));
        assert!(policy(json!({})).lets(&docs));
        assert!(!policy(json!({"allowedMcpServers": []})).lets(&docs));
        let some = policy(json!({
            "allowedMcpServers": [{"serverUrl": "https://*.example/*"}, {"serverName": "tool"}],
            "deniedMcpServers": [{"serverCommand": ["tool", "-x"]}]
        }));
        assert!(some.lets(&docs) && !some.lets(&tool), "a no counts more");
    }

    #[test]
    fn a_star_in_an_address_is_anything() {
        assert!(fits("https://a/*", "https://a/b"));
        assert!(fits("https://a/b", "https://a/b"));
        assert!(!fits("https://a/b", "https://a/bc"));
        assert!(fits("*.b/*/c", "x.b/1/2/c"));
        assert!(!fits("https://*.b/c", "https://a.evil/c"));
    }
}
