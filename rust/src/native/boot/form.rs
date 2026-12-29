//! What the head of a skill or of a role asks for beside its text: tools, a model, how hard to think,
//! hooks and servers. The names are those of Claude Code and of the open skills format.

use serde_json::{Value, json};

use super::front::{Page, split_outside};
use crate::model::effort::Effort;
use crate::model::tiers::Tier;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Form {
    /// The tools that a skill may use unasked, or the only ones that a role has.
    pub tools: Option<Vec<String>>,
    /// The tools that it has not.
    pub without: Vec<String>,
    pub tier: Option<Tier>,
    pub effort: Option<Effort>,
    /// As settings have them, with `hooks` on top.
    pub hooks: Option<Value>,
    /// A skill that a child does, and in which role.
    pub is_for_a_child: bool,
    pub role: Option<String>,
    /// The names of a skill's arguments, in their order.
    pub names: Vec<String>,
    /// How many replies a role may take.
    pub turns: Option<u64>,
    /// The skills that a role starts with.
    pub skills: Vec<String>,
    /// The servers that a role brings along, by name.
    pub servers: Value,
    pub mode: Option<String>,
    /// Whose notes a role keeps: `user`, `project` or `local`.
    pub memory: Option<String>,
    /// It is not told the person's and the project's instructions.
    pub is_uninstructed: bool,
}

impl Form {
    #[must_use]
    pub fn of(page: &Page) -> Self {
        let head = &page.head;
        let word = |key: &str| head.get(key).and_then(Value::as_str).map(str::to_owned);
        let is_on = |key: &str| head.get(key) == Some(&Value::Bool(true));
        let first = |keys: [&str; 2]| keys.into_iter().find_map(|key| head.get(key));
        let hooks = head.get("hooks").filter(|hooks| hooks.is_object());
        Self {
            tools: first(["allowed-tools", "tools"]).map(rules_in),
            without: first(["disallowed-tools", "disallowedTools"])
                .map(rules_in)
                .unwrap_or_default(),
            tier: word("model").and_then(|model| tier_of(&model)),
            effort: word("effort").and_then(|effort| Effort::parse(&effort)),
            hooks: hooks.map(|hooks| json!({ "hooks": hooks })),
            is_for_a_child: word("context").is_some_and(|context| context == "fork"),
            role: word("agent"),
            names: head.get("arguments").map(rules_in).unwrap_or_default(),
            turns: head.get("maxTurns").and_then(Value::as_u64),
            skills: head.get("skills").map(rules_in).unwrap_or_default(),
            servers: head.get("mcpServers").map(servers_in).unwrap_or_default(),
            mode: word("permissionMode"),
            memory: word("memory"),
            is_uninstructed: is_on("omitClaudeMd"),
        }
    }

    /// Whether a role without paths of its own is meant: it has tools, and none that writes.
    #[must_use]
    pub fn only_looks(&self) -> bool {
        let writes = |tool: &String| {
            ["Edit", "Write", "Bash"]
                .iter()
                .any(|w| tool.starts_with(w))
        };
        self.tools
            .as_ref()
            .is_some_and(|tools| !tools.iter().any(writes))
    }
}

/// The class of a model that is named by its family's word or its id.
pub fn tier_of(model: &str) -> Option<Tier> {
    let mut words = model.split(['-', '[', '_', '.']);
    words.find_map(Tier::of_claude_family)
}

/// Tools or names, in a list or in a line with commas or blanks between them.
fn rules_in(value: &Value) -> Vec<String> {
    let is_end = |c: char| c == ',' || c.is_whitespace();
    match value {
        Value::String(text) => {
            let parts = split_outside(text, ['(', ')'], is_end);
            parts.map(str::to_owned).collect()
        }
        Value::Array(all) => {
            let all = all.iter().filter_map(Value::as_str);
            all.map(|one| one.trim().to_owned()).collect()
        }
        _ => vec![],
    }
}

/// The servers that are described here; one that is only named is among the session's anyway.
fn servers_in(value: &Value) -> Value {
    match value {
        Value::Object(_) => value.clone(),
        Value::Array(all) => {
            let tables = all.iter().filter_map(Value::as_object).flatten();
            tables
                .map(|(name, entry)| (name.clone(), entry.clone()))
                .collect()
        }
        _ => Value::Null,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_head_says_what_is_asked_for_in_either_spelling() {
        let of = |head: &str| Form::of(&Page::of(&format!("---\n{head}\n---\nx")));
        let skill = of(
            "allowed-tools: Read, Bash(git add *) Bash(git commit:*)\nmodel: claude-haiku-4-5\neffort: low\ncontext: fork\nagent: Explore\narguments: [issue, branch]",
        );
        let tools = skill.tools.clone().unwrap();
        assert_eq!(tools, ["Read", "Bash(git add *)", "Bash(git commit:*)"]);
        assert_eq!(
            (skill.tier, skill.effort),
            (Some(Tier::T4), Some(Effort::Low))
        );
        assert!(skill.is_for_a_child && !skill.only_looks());
        assert_eq!(skill.names, ["issue", "branch"]);
        let role = of(
            "tools: [Read, Grep]\ndisallowedTools: WebFetch\nmodel: inherit\nmaxTurns: 7\nmemory: user\nmcpServers:\n  - known\n  - own:\n      command: serve",
        );
        assert!(role.only_looks());
        assert_eq!((role.tier, role.turns), (None, Some(7)));
        assert_eq!(role.without, ["WebFetch"]);
        assert_eq!(role.servers, json!({ "own": { "command": "serve" } }));
        assert_eq!(of("name: x"), Form::default());
    }
}
