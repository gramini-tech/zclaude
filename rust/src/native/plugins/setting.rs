//! What a plugin wants to know from the person: its `userConfig`, and what they have said.

use std::collections::BTreeMap;

use serde_json::{Map, Value};

use super::Plugin;

/// How a plugin's texts name one of its settings.
const NAMED: &str = "user_config.";

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Setting {
    pub about: String,
    pub value: Option<String>,
    /// Nobody is shown it, and no model reads it.
    pub is_secret: bool,
    /// The plugin does not work without it.
    pub is_needed: bool,
    pub(super) takes: Takes,
}

/// What a setting may be.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Takes {
    kind: String,
    /// Where only some values make sense.
    options: Vec<String>,
}

/// A value as a command and an address get it.
fn text(value: &Value) -> Option<String> {
    match value {
        Value::Null | Value::Object(_) => None,
        Value::String(text) => Some(text.clone()),
        Value::Array(all) => Some(all.iter().filter_map(text).collect::<Vec<_>>().join(",")),
        other => Some(other.to_string()),
    }
}

/// The settings that a manifest names, with what was `given` for them.
pub(super) fn read(
    wanted: Option<&Value>,
    given: &Map<String, Value>,
) -> BTreeMap<String, Setting> {
    let one = |(key, says): (&String, &Value)| {
        let word = |name: &str| says.get(name).and_then(Value::as_str).unwrap_or_default();
        let is = |name: &str| says.get(name).and_then(Value::as_bool) == Some(true);
        let options = says.get("options").and_then(Value::as_array);
        let about = [word("description"), word("title")];
        let about = about.into_iter().find(|text| !text.is_empty());
        let setting = Setting {
            about: about.unwrap_or_default().to_owned(),
            value: given
                .get(key)
                .or_else(|| says.get("default"))
                .and_then(text),
            is_secret: is("sensitive"),
            is_needed: is("required"),
            takes: Takes {
                kind: word("type").to_owned(),
                options: options.into_iter().flatten().filter_map(text).collect(),
            },
        };
        (key.clone(), setting)
    };
    let wanted = wanted.and_then(Value::as_object);
    wanted.into_iter().flatten().map(one).collect()
}

impl Takes {
    /// Whether it can be `value`, or what it has to be.
    pub(super) fn takes(&self, value: &str) -> Result<(), String> {
        let is_right = match self.kind.as_str() {
            "number" => value.parse::<f64>().is_ok(),
            "boolean" => ["true", "false"].contains(&value),
            _ => self.options.is_empty() || self.options.iter().any(|one| one == value),
        };
        let wanted = || match self.kind.as_str() {
            "number" => "a number".to_owned(),
            "boolean" => "true or false".to_owned(),
            _ => format!("one of {}", self.options.join(", ")),
        };
        is_right
            .then_some(())
            .ok_or_else(|| format!("It has to be {}.", wanted()))
    }
}

impl Setting {
    /// What it is, as a person may see it.
    #[must_use]
    pub fn shown(&self) -> &str {
        match &self.value {
            None if self.is_needed => "not set, and it needs it",
            None => "not set",
            Some(_) if self.is_secret => "set",
            Some(value) => value,
        }
    }
}

impl Plugin {
    pub(super) const fn settings(&self) -> &BTreeMap<String, Setting> {
        &self.settings
    }

    /// The settings that it needs and does not have.
    pub(super) fn wants(&self) -> Vec<&str> {
        let all = self.settings.iter();
        all.filter(|(_, one)| one.is_needed && one.value.is_none())
            .map(|(key, _)| key.as_str())
            .collect()
    }

    /// The value behind `user_config.<key>`, by that whole name.
    #[must_use]
    pub fn setting(&self, name: &str) -> Option<String> {
        self.settings.get(name.strip_prefix(NAMED)?)?.value.clone()
    }

    /// `text` with the settings in it that it names.
    #[must_use]
    pub fn filled(&self, text: &str) -> String {
        self.put_in(text, |one| one.value.clone().unwrap_or_default())
    }

    /// The same for a model, which reads no secret.
    #[must_use]
    pub fn told(&self, text: &str) -> String {
        self.put_in(text, |one| {
            if one.is_secret {
                "(a secret of the user's)".to_owned()
            } else {
                one.value.clone().unwrap_or_default()
            }
        })
    }

    fn put_in(&self, text: &str, value: impl Fn(&Setting) -> String) -> String {
        let all = self.settings.iter();
        all.fold(text.to_owned(), |text, (key, one)| {
            text.replace(&format!("${{{NAMED}{key}}}"), &value(one))
        })
    }

    /// Whether a text names a setting.
    #[must_use]
    pub fn is_named_in(text: &str) -> bool {
        text.contains(&format!("${{{NAMED}"))
    }

    /// The variables that its hooks have its settings in.
    #[must_use]
    pub fn variables(&self) -> Vec<(String, String)> {
        let all = self.settings.iter();
        all.filter_map(|(key, one)| {
            let name = format!("CLAUDE_PLUGIN_OPTION_{}", key.to_uppercase());
            Some((name, one.value.clone()?))
        })
        .collect()
    }
}
