//! Roles that a child can have: what a person, a project or a plugin keeps written for one kind of
//! work, in the files that Claude Code reads its agents from.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::Places;
use super::form::Form;
use super::front::Page;
use super::settings::Settings;
use crate::native::plugins::Plugin;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Role {
    pub name: String,
    /// When to use it, in its own words.
    pub about: String,
    pub path: PathBuf,
    /// The plugin that brought it.
    pub plugin: Option<Arc<Plugin>>,
}

impl Role {
    /// What it asks for, and what a session with it is told. What a project's role brings along
    /// counts once the person has agreed to that.
    pub fn read(&self, at: &Places, is_trusted: bool) -> std::io::Result<(Form, String)> {
        let page = Page::of(&std::fs::read_to_string(&self.path)?);
        let mut form = Form::of(&page);
        if !is_trusted && at.is_brought(&self.path) {
            form.hooks = None;
            form.memory = None;
            form.servers = serde_json::Value::Null;
        }
        let body = page.body.trim();
        let Some(plugin) = &self.plugin else {
            return Ok((form, body.to_owned()));
        };
        // As Claude Code has it: a plugin's role brings no hooks and servers of its own, and no leave.
        form.hooks = None;
        form.servers = serde_json::Value::Null;
        let folders = [("ROOT", &plugin.at), ("DATA", &plugin.data)];
        let body = folders.iter().fold(plugin.told(body), |body, (name, at)| {
            body.replace(&format!("${{CLAUDE_PLUGIN_{name}}}"), &at.to_string_lossy())
        });
        Ok((form, body))
    }
}

/// The folder in which the role `name` keeps notes from one session to the next, where it keeps any.
#[must_use]
pub fn notes(name: &str, form: &Form, at: &Places) -> Option<PathBuf> {
    let folder = match form.memory.as_deref()? {
        "user" => at.config.join("agent-memory"),
        "project" => at.root.join(".claude/agent-memory"),
        "local" => at.root.join(".claude/agent-memory-local"),
        _ => return None,
    };
    Some(folder.join(name.replace(':', "-")))
}

/// The role of a session that no other one started: the one that the settings name.
#[must_use]
pub fn named(settings: &Settings, roles: &[Role]) -> Option<Role> {
    let name = settings.get("/agent")?.as_str()?;
    roles.iter().find(|role| role.name == name).cloned()
}

/// Every role by name; of two with one name the person's own wins.
#[must_use]
pub fn read(at: &Places, plugins: &[Arc<Plugin>]) -> Vec<Role> {
    let mut found = BTreeMap::new();
    for plugin in plugins {
        pages(plugin.agents(), Some(plugin), &mut found);
    }
    for inner in at.folders() {
        folder(&inner.join(".claude"), &mut found);
    }
    folder(&at.config, &mut found);
    found.into_values().collect()
}

fn folder(at: &Path, found: &mut BTreeMap<String, Role>) {
    pages(super::markdown_in(&at.join("agents")), None, found);
}

fn pages(all: Vec<PathBuf>, plugin: Option<&Arc<Plugin>>, found: &mut BTreeMap<String, Role>) {
    let named = |name: String| match plugin {
        Some(plugin) => format!("{}:{name}", plugin.name),
        None => name,
    };
    for path in all {
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let page = Page::of(&text);
        // Without both it is a page about agents and no role.
        let (Some(name), Some(about)) = (page.text("name"), page.text("description")) else {
            continue;
        };
        let role = Role {
            name: named(name),
            about,
            path,
            plugin: plugin.cloned(),
        };
        found.insert(role.name.clone(), role);
    }
}

#[cfg(test)]
mod tests {
    use super::super::testkit::scratch;
    use super::*;

    #[test]
    fn the_persons_role_wins_and_a_page_without_a_head_is_none() {
        let at = scratch("");
        at.work(
            ".claude/agents/tester.md",
            "---\nname: tester\ndescription: The project's.\n---\nTest it.",
        );
        at.config("agents/README.md", "About agents.");
        let one = read(&at.places, &[]);
        assert_eq!(one.len(), 1);
        assert_eq!(one[0].read(&at.places, true).unwrap().1, "Test it.");
        at.config(
            "agents/deep/tester.md",
            "---\nname: tester\ndescription: Mine.\n---\nMy way.",
        );
        let mine = read(&at.places, &[]);
        assert_eq!((mine.len(), mine[0].about.as_str()), (1, "Mine."));
    }
}
