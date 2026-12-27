//! The hooks as a person reads them.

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
    match by {
        By::Settings => "your settings".to_owned(),
        By::Plugin(at) => {
            let name = at.file_name().unwrap_or(at.as_os_str());
            format!("the plugin {}", name.to_string_lossy())
        }
        By::Us => "cdeck".to_owned(),
    }
}

fn runs(hook: &Hook) -> String {
    let args = hook.args.iter().flatten().map(String::as_str);
    let all: Vec<&str> = std::iter::once(hook.command.as_str()).chain(args).collect();
    redact(&all.join(" "))
}

/// Each hook: its moment, what it is for, what it runs, and whose it is.
#[must_use]
pub fn listed(hooks: &Hooks) -> Vec<[String; 4]> {
    let row = |hook: &Hook| {
        [
            hook.event.clone(),
            fits(&hook.matcher),
            runs(hook),
            whose(&hook.by),
        ]
    };
    hooks.all.iter().map(row).collect()
}
