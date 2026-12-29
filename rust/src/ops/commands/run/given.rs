//! What one session is given beside what the settings files say, put together as settings of its own.

use serde_json::{Value, json};

use crate::model::cli::CliError;
use crate::native::gate::trust::TRUSTS;

/// Each option as it was written, as often as it was given.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Given {
    settings: Vec<String>,
    servers: Vec<String>,
    allow: Vec<String>,
    deny: Vec<String>,
    /// Said to it before everything else.
    say: Vec<String>,
    role: Vec<String>,
    turns: Vec<String>,
    /// What the project brings along may work, for this session.
    pub(super) trusts: bool,
}

impl Given {
    pub(super) fn option(&mut self, flag: &str) -> Option<&mut Vec<String>> {
        Some(match flag {
            "--settings" => &mut self.settings,
            "--mcp" => &mut self.servers,
            "--allow" => &mut self.allow,
            "--deny" => &mut self.deny,
            "--say" => &mut self.say,
            "--role" => &mut self.role,
            "--turns" => &mut self.turns,
            _ => return None,
        })
    }

    pub(super) fn turns(&self) -> Result<Option<u64>, CliError> {
        let read = |text: &String| {
            let count = text.trim().parse::<u64>().ok().filter(|count| *count > 0);
            count.ok_or_else(|| CliError::usage("--turns takes a number of replies, such as 20."))
        };
        self.turns.last().map(read).transpose()
    }

    /// All of it as the text of a settings file; `None` where nothing was given.
    pub(super) fn settings(&self) -> Result<Option<String>, CliError> {
        let mut all = json!({});
        let files = self.settings.iter().map(|word| (word, "--settings"));
        for (word, flag) in files.chain(self.servers.iter().map(|word| (word, "--mcp"))) {
            join(&mut all, object(word, flag)?);
        }
        let rules = json!({ "allow": self.allow, "deny": self.deny });
        if !(self.allow.is_empty() && self.deny.is_empty()) {
            join(&mut all, json!({ "permissions": rules }));
        }
        if !self.say.is_empty() {
            join(
                &mut all,
                json!({ "appendSystemPrompt": self.say.join("\n\n") }),
            );
        }
        if let Some(role) = self.role.last() {
            join(&mut all, json!({ "agent": role }));
        }
        if self.trusts {
            join(&mut all, json!({ TRUSTS: true }));
        }
        Ok((all != json!({})).then(|| all.to_string()))
    }
}

/// Put `more` into `into`: tables and lists are joined, of anything else the later one counts.
fn join(into: &mut Value, more: Value) {
    match (into, more) {
        (Value::Object(into), Value::Object(more)) => {
            for (key, value) in more {
                join(into.entry(key).or_insert(Value::Null), value);
            }
        }
        (Value::Array(into), Value::Array(more)) => into.extend(more),
        (into, more) => *into = more,
    }
}

/// A JSON object, written out or in a file.
pub(super) fn object(word: &str, flag: &str) -> Result<Value, CliError> {
    let wrong = |why: String| {
        CliError::usage(format!(
            "{flag} takes a JSON object or a file with one: {why}"
        ))
    };
    let text = if word.trim_start().starts_with('{') {
        word.to_owned()
    } else {
        std::fs::read_to_string(word).map_err(|error| wrong(format!("{word}: {error}")))?
    };
    let read = serde_json::from_str(&text)
        .ok()
        .or_else(|| crate::model::jsonc::parse(&text));
    read.filter(Value::is_object)
        .ok_or_else(|| wrong(format!("{word} is none.")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_that_a_session_is_given_is_one_settings_file() {
        let mut given = Given::default();
        assert_eq!(given.settings().unwrap(), None);
        let mut put = |flag: &str, value: &str| given.option(flag).unwrap().push(value.to_owned());
        put(
            "--settings",
            r#"{"permissions": {"allow": ["Read"]}, "language": "Dutch"}"#,
        );
        put("--allow", "Bash(git *)");
        put("--deny", "WebFetch");
        put(
            "--mcp",
            r#"{"mcpServers": {"docs": {"url": "https://docs.example"}}}"#,
        );
        put("--say", "Be brief.");
        put("--say", "Use metres.");
        put("--turns", "7");
        given.trusts = true;
        let settings: Value = serde_json::from_str(&given.settings().unwrap().unwrap()).unwrap();
        assert_eq!(
            settings["permissions"]["allow"],
            json!(["Read", "Bash(git *)"])
        );
        assert_eq!(settings["appendSystemPrompt"], "Be brief.\n\nUse metres.");
        assert_eq!(
            settings["mcpServers"]["docs"]["url"],
            "https://docs.example"
        );
        assert_eq!(settings[TRUSTS], true);
        assert_eq!(given.turns().unwrap(), Some(7));
        given.option("--mcp").unwrap().push("[]".to_owned());
        assert!(given.settings().is_err());
        assert!(given.option("--fast").is_none());
    }
}
