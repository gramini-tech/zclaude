//! What a server says about itself: its tools, its prompts, how to use it.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub const RESOURCES: &str = "resources/list";
pub const RESOURCE: &str = "resources/read";

/// A tool that a server offers.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Offer {
    pub name: String,
    #[serde(default)]
    pub about: String,
    #[serde(default)]
    pub input: Value,
    /// What is asked of the server when it is no tool of its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asks: Option<String>,
}

/// A prompt that a server keeps ready.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Prompt {
    pub name: String,
    #[serde(default)]
    pub about: String,
    /// The names of what it takes, in order.
    #[serde(default)]
    pub takes: Vec<String>,
}

/// What a server says about itself.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Card {
    pub tools: Vec<Offer>,
    /// How to use it, in its own words.
    #[serde(default)]
    pub instructions: String,
    #[serde(default)]
    pub prompts: Vec<Prompt>,
}

impl Card {
    #[must_use]
    pub fn tool(&self, name: &str) -> Option<&Offer> {
        self.tools.iter().find(|tool| tool.name == name)
    }
}

fn word(of: &Value, key: &str) -> Option<String> {
    of.get(key).and_then(Value::as_str).map(str::to_owned)
}

pub fn offer(tool: &Value) -> Option<Offer> {
    Some(Offer {
        name: word(tool, "name")?,
        about: word(tool, "description").unwrap_or_default(),
        input: tool.get("inputSchema").cloned().unwrap_or_default(),
        asks: None,
    })
}

pub fn prompt(prompt: &Value) -> Option<Prompt> {
    let takes = prompt.get("arguments").and_then(Value::as_array);
    Some(Prompt {
        name: word(prompt, "name")?,
        about: word(prompt, "description").unwrap_or_default(),
        takes: takes
            .into_iter()
            .flatten()
            .filter_map(|one| word(one, "name"))
            .collect(),
    })
}

/// The files and records that a server shows are reached as tools of it.
pub fn resource_tools() -> [Offer; 2] {
    let of = |name: &str, about: &str, input: Value, asks: &str| Offer {
        name: name.to_owned(),
        about: about.to_owned(),
        input,
        asks: Some(asks.to_owned()),
    };
    [
        of(
            "list_resources",
            "List the resources (files, records, pages) that this server shows, each with its uri",
            json!({ "type": "object", "properties": {} }),
            RESOURCES,
        ),
        of(
            "read_resource",
            "Read a resource of this server by its uri",
            json!({ "type": "object", "required": ["uri"], "properties": { "uri": { "type": "string" } } }),
            RESOURCE,
        ),
    ]
}
