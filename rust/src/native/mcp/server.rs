//! What a settings file says about an MCP server.

use std::collections::BTreeMap;
use std::time::Duration;

use serde_json::Value;

use super::Given;

/// How an entry names the session that a server runs for. It is filled in when it starts, so that
/// what the server offers is remembered for all sessions.
pub const SESSION: &str = "${CLAUDE_SESSION_ID}";

/// A server, as a settings file names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Server {
    pub name: String,
    pub how: How,
    /// How long one call may take, where the file says so.
    pub limit: Option<Duration>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum How {
    Program {
        command: String,
        args: Vec<String>,
        env: BTreeMap<String, String>,
    },
    Http(Http),
}

/// A server at an address.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Http {
    pub url: String,
    pub headers: BTreeMap<String, String>,
    /// A command that says more headers, as JSON.
    pub helper: Option<String>,
    /// What there is to know about its sign-in.
    pub given: Given,
    pub speaks: Speaks,
}

/// Which way a server at an address speaks.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Speaks {
    /// Each answer comes back with its question.
    #[default]
    Http,
    /// As was usual until 2025: answers come over a stream of their own.
    Sse,
    /// It is an agent, which speaks A2A.
    Agent,
}

impl Speaks {
    /// As an entry says, or its address: that of an agent's card has a name of its own.
    fn of(kind: Option<&str>, url: &str) -> Self {
        let names_a_card = || url.ends_with("/agent-card.json") || url.ends_with("/agent.json");
        match kind {
            Some("sse") => Self::Sse,
            Some("a2a") => Self::Agent,
            _ if names_a_card() => Self::Agent,
            _ => Self::Http,
        }
    }
}

impl Server {
    /// An entry of `mcpServers`, with `${VAR}` and `${VAR:-default}` filled in.
    #[must_use]
    pub fn of(name: &str, entry: &Value, var: &dyn Fn(&str) -> Option<String>) -> Option<Self> {
        let how = if entry.get("url").is_some() {
            How::Http(at_address(entry, var)?)
        } else {
            program(entry, var)?
        };
        let limit = entry.get("timeout").and_then(Value::as_u64);
        Some(Self {
            name: name.to_owned(),
            how,
            limit: limit.filter(|ms| *ms > 0).map(Duration::from_millis),
        })
    }
}

/// A name for exactly this configuration, that says nothing of what is in it.
#[must_use]
pub fn mark(server: &Server) -> String {
    use sha2::{Digest as _, Sha256};
    let digest = Sha256::digest(format!("{server:?}").as_bytes());
    crate::model::paths::hex(digest.get(..12).unwrap_or_default())
}

type Var<'a> = &'a dyn Fn(&str) -> Option<String>;

fn text(entry: &Value, key: &str, var: Var<'_>) -> Option<String> {
    Some(filled(entry.get(key)?.as_str()?, var))
}

fn table(entry: &Value, key: &str, var: Var<'_>) -> BTreeMap<String, String> {
    let all = entry.get(key).and_then(Value::as_object);
    all.into_iter()
        .flatten()
        .filter_map(|(k, v)| Some((k.clone(), filled(v.as_str()?, var))))
        .collect()
}

fn at_address(entry: &Value, var: Var<'_>) -> Option<Http> {
    let url = text(entry, "url", var)?;
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return None;
    }
    let given = entry.get("oauth").cloned().unwrap_or_default();
    Some(Http {
        speaks: Speaks::of(text(entry, "type", var).as_deref(), &url),
        url,
        headers: table(entry, "headers", var),
        helper: text(entry, "headersHelper", var),
        given: serde_json::from_value(given).unwrap_or_default(),
    })
}

fn program(entry: &Value, var: Var<'_>) -> Option<How> {
    let args = entry.get("args").and_then(Value::as_array);
    let args = args.into_iter().flatten();
    Some(How::Program {
        command: text(entry, "command", var)?,
        args: args
            .filter_map(|a| Some(filled(a.as_str()?, var)))
            .collect(),
        env: table(entry, "env", var),
    })
}

/// `text` with `${VAR}` and `${VAR:-default}` filled in.
pub fn filled(text: &str, var: &dyn Fn(&str) -> Option<String>) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some((before, after)) = rest.split_once("${") {
        out.push_str(before);
        let Some((name, after)) = after.split_once('}') else {
            out.push_str("${");
            rest = after;
            continue;
        };
        let (name, default) = match name.split_once(":-") {
            Some((name, default)) => (name, Some(default)),
            None => (name, None),
        };
        out.push_str(&var(name).or(default.map(str::to_owned)).unwrap_or_default());
        rest = after;
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_servers_entry_is_read_with_its_variables() {
        let var = |name: &str| (name == "KEY").then(|| "k".to_owned());
        let entry = json!({
            "type": "sse", "url": "https://x/${KEY}", "headers": { "A": "${NONE:-d} ${KEY}" },
            "headersHelper": "say-headers", "timeout": 1500, "oauth": { "clientId": "c" },
        });
        let server = Server::of("s", &entry, &var).unwrap();
        assert_eq!(
            server.how,
            How::Http(Http {
                url: "https://x/k".into(),
                headers: [("A".to_owned(), "d k".to_owned())].into(),
                helper: Some("say-headers".into()),
                given: Given {
                    client_id: Some("c".into()),
                    ..Given::default()
                },
                speaks: Speaks::Sse,
            })
        );
        assert_eq!(server.limit, Some(Duration::from_millis(1500)));
        assert_eq!(Speaks::of(Some("a2a"), "https://a"), Speaks::Agent);
        let card = "https://a/.well-known/agent-card.json";
        assert_eq!(Speaks::of(Some("http"), card), Speaks::Agent);
        assert!(!mark(&server).contains('k') || mark(&server).len() == 24);
        for none in [json!({"args":[]}), json!({"type":"ws","url":"wss://x"})] {
            assert!(Server::of("s", &none, &var).is_none());
        }
    }
}
