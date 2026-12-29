//! The hooks as a person reads them.

use std::path::Path;

use super::{By, Hook, Hooks, Matcher};
use crate::model::logger::redact;

fn fits(matcher: &Matcher) -> String {
    match matcher {
        Matcher::Any => "all".to_owned(),
        Matcher::Names(names) => names.join(", "),
        Matcher::Like(like) => like.to_string(),
    }
}

fn whose(by: &By) -> String {
    let named = |what: &str, at: &Path| {
        let name = at.file_name().unwrap_or(at.as_os_str());
        format!("{what} {}", name.to_string_lossy())
    };
    match by {
        By::Settings => "your settings".to_owned(),
        By::Plugin(plugin) => format!("the plugin {}", plugin.name),
        By::Page(at) => named("the skill or role in", at),
    }
}

/// Each hook: its moment, what it is for, what it runs, and whose it is.
#[must_use]
pub fn listed(hooks: &Hooks) -> Vec<[String; 4]> {
    let row = |hook: &Hook| {
        [
            hook.event.clone(),
            fits(&hook.matcher),
            redact(&hook.way.words()),
            whose(&hook.by),
        ]
    };
    hooks.all.iter().map(|hook| row(hook)).collect()
}
