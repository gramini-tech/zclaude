//! What a person is told of plugins.

use std::collections::BTreeMap;

use serde_json::{Value, json};

use super::super::source::Source;
use super::super::{Plugin, Stands};
use crate::model::logger::redact;
use crate::native::boot::skills::first_sentence;

/// As much as is said about one in a list.
const ABOUT: usize = 110;

fn count(n: usize, one: &str) -> Option<String> {
    match n {
        0 => None,
        1 => Some(format!("1 {one}")),
        n => Some(format!("{n} {one}s")),
    }
}

/// The commands and addresses of its hooks.
fn hooks(plugin: &Plugin) -> Vec<String> {
    let files = plugin.hooks().into_iter().flatten();
    let mut all = Vec::new();
    for file in files {
        let moments = file.get("hooks").and_then(Value::as_object);
        for (moment, groups) in moments.into_iter().flatten() {
            let groups = groups.as_array().into_iter().flatten();
            let hooks = groups.filter_map(|group| group.get("hooks")?.as_array());
            all.extend(hooks.flatten().map(|hook| {
                let does = ["command", "url", "tool", "prompt"];
                let does = does.iter().find_map(|key| hook.get(*key)?.as_str());
                let does = first_sentence(does.unwrap_or_default(), ABOUT);
                format!("{moment}: `{}`", redact(&does))
            }));
        }
    }
    all
}

/// Each of its servers with what it runs, or its address.
fn servers(plugin: &Plugin) -> Vec<String> {
    let runs = |entry: &Value| {
        let word = |key: &str| entry.get(key).and_then(Value::as_str);
        let args = entry.get("args").and_then(Value::as_array);
        let args = args.into_iter().flatten().filter_map(Value::as_str);
        let program = word("command").map(|program| {
            let all: Vec<&str> = std::iter::once(program).chain(args).collect();
            all.join(" ")
        });
        program
            .or_else(|| word("url").map(str::to_owned))
            .unwrap_or_default()
    };
    let one = |(name, entry): (String, Value)| format!("{name}: `{}`", redact(&runs(&entry)));
    let all = plugin.servers().into_iter().chain(plugin.code_servers());
    all.map(one).collect()
}

/// What it brings along, in a line.
fn brings(plugin: &Plugin) -> String {
    let skills = plugin.skills().len() + plugin.commands().len();
    let all = [
        count(skills, "skill"),
        count(plugin.agents().len(), "role"),
        count(hooks(plugin).len(), "hook"),
        count(plugin.servers().len(), "server"),
        count(plugin.code_servers().len(), "language server"),
        count(plugin.styles().len(), "style"),
    ];
    let all: Vec<String> = all.into_iter().flatten().collect();
    if all.is_empty() {
        "nothing that Native uses".to_owned()
    } else {
        all.join(", ")
    }
}

/// What is still to be set, as a sentence after others.
pub(super) fn wants(plugin: &Plugin) -> String {
    let wants = plugin.wants();
    if wants.is_empty() {
        return String::new();
    }
    let first = wants.first().copied().unwrap_or_default();
    format!(
        " It needs {} first: `set {} {first} <value>`.",
        wants.join(" and "),
        plugin.id
    )
}

/// What a person hears of a plugin that has just come.
pub(super) fn new(plugin: &Plugin, is_on: bool) -> String {
    let runs: Vec<String> = hooks(plugin).into_iter().chain(servers(plugin)).collect();
    let mut text = format!("{} is here, with {}.", plugin.id, brings(plugin));
    if !runs.is_empty() {
        let lines: Vec<String> = runs.iter().map(|line| format!("- {line}")).collect();
        text = format!("{text} These run with your rights:\n{}\n", lines.join("\n"));
    }
    let left_out = plugin.left_out();
    if !left_out.is_empty() {
        text = format!("{text} Native has no use for its {}.", left_out.join(", "));
    }
    if !is_on {
        text = format!("{text} It is off: `enable {}`.", plugin.id);
    }
    format!("{text}{}", wants(plugin))
}

/// Every plugin as another program reads it.
#[must_use]
pub fn rows(all: &[Stands]) -> Value {
    let row = |one: &Stands| {
        json!({
            "id": one.plugin.id, "on": one.is_on, "ours": one.is_ours, "path": one.plugin.at,
            "about": one.plugin.about(), "needs": one.plugin.wants(),
        })
    };
    json!({ "plugins": all.iter().map(row).collect::<Vec<_>>() })
}

pub(super) fn list(
    all: &[Stands],
    missing: &[String],
    markets: &BTreeMap<String, Source>,
) -> String {
    let row = |one: &Stands| {
        let how = if one.is_on { "" } else { " (off)" };
        let whose = if one.is_ours { "" } else { ", by Claude Code" };
        let (id, wants) = (&one.plugin.id, wants(&one.plugin));
        format!("- {id}{how}: {}{whose}.{wants}", brings(&one.plugin))
    };
    let mut lines: Vec<String> = all.iter().map(row).collect();
    lines.extend(
        missing
            .iter()
            .map(|id| format!("- {id}: the settings want it, and it is not here. `add {id}`")),
    );
    if lines.is_empty() {
        lines.push("No plugin is here.".to_owned());
    }
    if !markets.is_empty() {
        let of = |(name, source): (&String, &Source)| format!("- {name}: {}", source.words());
        lines.push(format!(
            "\nMarketplaces, in which `find <words>` looks:\n{}",
            markets.iter().map(of).collect::<Vec<_>>().join("\n")
        ));
    }
    lines.join("\n")
}

pub(super) fn about(one: &Stands) -> String {
    let plugin = &one.plugin;
    let mut lines = vec![format!("{}: {}", plugin.id, plugin.about())];
    let names = |all: Vec<(String, std::path::PathBuf)>| {
        let all = all.into_iter().map(|(name, _)| name);
        all.collect::<Vec<_>>().join(", ")
    };
    let agents = plugin.agents().into_iter();
    let agents = agents.map(|page| {
        (
            page.file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
            page,
        )
    });
    let settings = plugin.settings().iter();
    let settings = settings.map(|(key, one)| format!("{key} ({}): {}", one.shown(), one.about));
    let parts = [
        ("Skills", names(plugin.skills())),
        ("Commands", names(plugin.commands())),
        ("Roles", names(agents.collect())),
        ("Hooks", hooks(plugin).join("; ")),
        ("Servers", servers(plugin).join("; ")),
        ("Settings", settings.collect::<Vec<_>>().join("; ")),
        ("Not used by Native", plugin.left_out().join(", ")),
        ("Folder", plugin.at.display().to_string()),
    ];
    let parts = parts.into_iter().filter(|(_, text)| !text.is_empty());
    lines.extend(parts.map(|(what, text)| format!("- {what}: {text}")));
    lines.join("\n")
}

/// What a search came to, the first `most` of it.
pub(super) fn found(all: &[(String, String)], most: usize) -> String {
    if all.is_empty() {
        return "Nothing in the marketplaces that are here has all these words.".to_owned();
    }
    let row = |(id, about): &(String, String)| format!("- {id}: {}", first_sentence(about, ABOUT));
    let mut lines: Vec<String> = all.iter().take(most).map(row).collect();
    let more = all.len().saturating_sub(most);
    if more > 0 {
        lines.push(format!("And {more} more: say another word."));
    }
    lines.join("\n")
}
