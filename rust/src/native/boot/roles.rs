//! Roles that a child can have: what a person, a project or a plugin keeps written for one kind of
//! work, in the files that Claude Code reads its agents from.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use super::Places;
use super::front::Page;
use super::skills::Plugin;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Role {
    pub name: String,
    /// When to use it, in its own words.
    pub about: String,
    pub path: PathBuf,
}

impl Role {
    /// What a child with it is told.
    pub fn text(&self) -> std::io::Result<String> {
        let page = Page::of(&std::fs::read_to_string(&self.path)?);
        Ok(page.body.trim().to_owned())
    }
}

/// Every role by name; of two with one name the person's own wins.
#[must_use]
pub fn read(at: &Places, plugins: &[Plugin]) -> Vec<Role> {
    let mut found = BTreeMap::new();
    for plugin in plugins {
        folder(&plugin.at, &format!("{}:", plugin.name), &mut found);
    }
    let inside = at.cwd.ancestors().take_while(|f| f.starts_with(&at.root));
    let mut folders: Vec<&Path> = inside.collect();
    folders.reverse();
    for inner in folders {
        folder(&inner.join(".claude"), "", &mut found);
    }
    folder(&at.config, "", &mut found);
    found.into_values().collect()
}

fn folder(at: &Path, prefix: &str, found: &mut BTreeMap<String, Role>) {
    for path in super::markdown_in(&at.join("agents")) {
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let page = Page::of(&text);
        // Without both it is a page about agents and no role.
        let (Some(name), Some(about)) = (page.text("name"), page.text("description")) else {
            continue;
        };
        let role = Role {
            name: format!("{prefix}{name}"),
            about,
            path,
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
        assert_eq!(one[0].text().unwrap(), "Test it.");
        at.config(
            "agents/deep/tester.md",
            "---\nname: tester\ndescription: Mine.\n---\nMy way.",
        );
        let mine = read(&at.places, &[]);
        assert_eq!((mine.len(), mine[0].about.as_str()), (1, "Mine."));
    }
}
