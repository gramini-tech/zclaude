//! The words of the protocol in each of its versions, and what an agent's card says.

use std::fmt::Write as _;

use serde_json::{Map, Value, json};
use url::Url;

use super::super::McpError;
use crate::session::ids::ItemId;

/// Where an agent's card is, on its own machine.
pub const CARD: &str = "/.well-known/agent-card.json";
/// The way of speaking that is known here.
const JSON_RPC: &str = "JSONRPC";

/// What one version calls things.
#[derive(Debug, PartialEq, Eq)]
pub struct Words {
    pub version: &'static str,
    pub send: &'static str,
    pub get: &'static str,
    pub cancel: &'static str,
    user: &'static str,
    /// How it is told to answer before the work is done.
    at_once: (&'static str, bool),
    /// It says of each thing what it is.
    has_kinds: bool,
}

static NOW: Words = Words {
    version: "1.0",
    send: "SendMessage",
    get: "GetTask",
    cancel: "CancelTask",
    user: "ROLE_USER",
    at_once: ("returnImmediately", true),
    has_kinds: false,
};

static BEFORE: Words = Words {
    version: "0.3",
    send: "message/send",
    get: "tasks/get",
    cancel: "tasks/cancel",
    user: "user",
    at_once: ("blocking", false),
    has_kinds: true,
};

impl Words {
    fn kind(&self, kind: &str) -> Option<(String, Value)> {
        self.has_kinds.then(|| named("kind", kind.into()))
    }

    /// What is sent to say `text`, in a conversation or to a task where there is one. It answers at
    /// once, and the work goes on there.
    pub fn said(
        &self,
        text: &str,
        context: Option<String>,
        task: Option<String>,
    ) -> Map<String, Value> {
        let part: Map<String, Value> = [named("text", text.into())]
            .into_iter()
            .chain(self.kind("text"))
            .collect();
        let message: Map<String, Value> = [
            named("messageId", ItemId::fresh().as_str().into()),
            named("role", self.user.into()),
            named("parts", json!([part])),
        ]
        .into_iter()
        .chain(self.kind("message"))
        .chain(context.map(|id| named("contextId", id.into())))
        .chain(task.map(|id| named("taskId", id.into())))
        .collect();
        let (name, is_so) = self.at_once;
        let how = Map::from_iter([named(name, is_so.into())]);
        Map::from_iter([
            named("message", message.into()),
            named("configuration", how.into()),
        ])
    }
}

fn named(name: &str, value: Value) -> (String, Value) {
    (name.to_owned(), value)
}

/// Where and how an agent is spoken to.
#[derive(Debug, PartialEq, Eq)]
pub struct Interface {
    pub url: String,
    pub words: &'static Words,
    pub tenant: Option<String>,
}

fn text<'a>(of: &'a Value, key: &str) -> Option<&'a str> {
    of.get(key).and_then(Value::as_str)
}

impl Interface {
    /// The first of a card that can be used here.
    pub fn of(card: &Value) -> Result<Self, McpError> {
        let all = card.get("supportedInterfaces").and_then(Value::as_array);
        let mut all = all.into_iter().flatten();
        let own = all.find_map(|one| {
            let words = match text(one, "protocolVersion")?.split('.').next()? {
                "1" => &NOW,
                "0" => &BEFORE,
                _ => return None,
            };
            let is_known = text(one, "protocolBinding") == Some(JSON_RPC);
            Self::at(one, words).filter(|_| is_known)
        });
        let is_older = text(card, "preferredTransport").is_none_or(|way| way == JSON_RPC);
        let older = || Self::at(card, &BEFORE).filter(|_| is_older);
        own.or_else(older).ok_or_else(|| {
            McpError::Gone("its card names no way of speaking that is known here".to_owned())
        })
    }

    fn at(one: &Value, words: &'static Words) -> Option<Self> {
        Some(Self {
            url: text(one, "url")?.to_owned(),
            words,
            tenant: text(one, "tenant").map(str::to_owned),
        })
    }
}

pub fn address(url: &str) -> Result<Url, McpError> {
    Url::parse(url).map_err(|error| McpError::Gone(format!("{url}: {error}")))
}

/// The one tool that an agent is.
pub fn tool(card: &Value) -> Value {
    let name = text(card, "name").unwrap_or("An agent");
    let mut about = format!(
        "Ask {name}, an agent elsewhere that sees nothing of this conversation or its files. {}",
        text(card, "description").unwrap_or_default()
    );
    let skills = card.get("skills").and_then(Value::as_array);
    for skill in skills.into_iter().flatten() {
        let of = |key: &str| text(skill, key).unwrap_or_default();
        let _ = write!(about, "\n- {}: {}", of("name"), of("description"));
    }
    let id = json!({ "type": "string" });
    json!({
        "name": "ask",
        "description": about,
        "inputSchema": { "type": "object", "properties": {
            "message": { "type": "string", "description": "All that it has to know. Left out, `thread` is looked at again." },
            "thread": {
                "type": "object", "properties": { "context": id, "task": id },
                "description": "As an answer of it gave it, to go on there",
            },
        } },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_card_says_where_and_in_which_words_an_agent_is_spoken_to() {
        let one = |way: &str, version: &str| json!({ "url": format!("https://a/{way}{version}"), "protocolBinding": way, "protocolVersion": version, "tenant": "t" });
        let of = |all: &[Value]| Interface::of(&json!({ "supportedInterfaces": all }));
        let new = of(&[
            one("GRPC", "1.0"),
            one("JSONRPC", "2.0"),
            one("JSONRPC", "1.0"),
        ])
        .unwrap();
        assert_eq!((&*new.url, new.words), ("https://a/JSONRPC1.0", &NOW));
        assert_eq!(new.tenant.as_deref(), Some("t"));
        assert_eq!(of(&[one("JSONRPC", "0.3")]).unwrap().words, &BEFORE);
        assert!(of(&[one("GRPC", "1.0")]).is_err());
        let old = Interface::of(&json!({ "url": "https://a", "protocolVersion": "0.3.0" }));
        assert_eq!(old.unwrap().words, &BEFORE);
        assert!(
            Interface::of(&json!({ "url": "https://a", "preferredTransport": "GRPC" })).is_err()
        );
    }
}
