//! What a plugin brings along beside pages and servers: hooks, and what else it needs.

use serde_json::{Value, json};

use super::Plugin;
use super::parts::each;
use crate::session::event::Fault;

/// What Native has no use for, by the field that names it and the folder that it is usually in.
const LEFT_OUT: [(&str, &str); 4] = [
    ("workflows", "workflows"),
    ("themes", "themes"),
    ("monitors", "monitors"),
    ("channels", "channels"),
];

/// What a plugin calls another that it needs.
fn needed(one: &Value) -> Option<String> {
    let word = |key: &str| one.get(key).and_then(Value::as_str);
    let named = || {
        let market = word("marketplace").map(|market| format!("@{market}"));
        Some(format!("{}{}", word("name")?, market.unwrap_or_default()))
    };
    one.as_str().map(str::to_owned).or_else(named)
}

/// The hooks of a manifest as a file has them: under a word that a manifest leaves out.
fn as_file(part: &Value) -> Value {
    if part.get("hooks").is_some_and(Value::is_object) {
        part.clone()
    } else {
        json!({ "hooks": part })
    }
}

impl Plugin {
    /// Its hooks, each part in the form of a settings file; or why one is not read.
    #[must_use]
    pub fn hooks(&self) -> Vec<Result<Value, Fault>> {
        let usual = self.file("hooks/hooks.json").map(Option::unwrap_or_default);
        let named = each(self.says.get("hooks")).into_iter();
        let named = named.map(|part| {
            let file = part.as_str().map(|path| self.file(path));
            file.map_or_else(
                || Ok(as_file(part)),
                |file| file.map(Option::unwrap_or_default),
            )
        });
        std::iter::once(usual).chain(named).collect()
    }

    /// Other plugins that it needs, as it names them.
    pub(super) fn needs(&self) -> Vec<String> {
        let all = each(self.says.get("dependencies")).into_iter();
        all.filter_map(needed).collect()
    }

    /// Whether it wants to be off until somebody switches it on.
    pub(super) fn begins_off(&self) -> bool {
        self.says.get("defaultEnabled") == Some(&json!(false))
    }

    /// What of it Native does not use.
    pub(super) fn left_out(&self) -> Vec<&'static str> {
        let beside = self.says.get("experimental");
        let is_there = |(key, folder): &(&str, &str)| {
            let is_named = [Some(&self.says), beside]
                .iter()
                .flatten()
                .any(|says| says.get(*key).is_some());
            is_named || self.at.join(folder).is_dir()
        };
        let all = LEFT_OUT.iter().filter(|one| is_there(one));
        all.map(|(key, _)| *key).collect()
    }
}
