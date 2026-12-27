//! Skills and commands: what a person keeps written down for a kind of work. The model is given
//! their names and first sentences; the text comes when one is used.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use super::Places;
use super::front::Page;
use super::settings::{Settings, json_file};
use crate::native::opinion::builtin;

/// For all of them together in the frozen prefix.
const LISTED: usize = 6000;
/// The least that is said about one, before the list has only names.
const ABOUT_MIN: usize = 40;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skill {
    pub name: String,
    /// When to use it, in its own words.
    pub about: String,
    pub path: PathBuf,
    /// Whether the model may choose it; otherwise only the person does.
    pub offered: bool,
}

/// An installed plugin that is switched on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plugin {
    pub name: String,
    pub at: PathBuf,
}

/// Every skill and command by name; of two with one name the person's own wins.
#[must_use]
pub fn read(at: &Places, plugins: &[Plugin]) -> Vec<Skill> {
    let mut found = BTreeMap::new();
    folder(&at.home, "", &mut found);
    for plugin in plugins {
        folder(&plugin.at, &format!("{}:", plugin.name), &mut found);
    }
    let mut folders: Vec<&Path> = at
        .cwd
        .ancestors()
        .take_while(|f| f.starts_with(&at.root))
        .collect();
    folders.reverse();
    for inner in folders {
        folder(&inner.join(".agents"), "", &mut found);
        folder(&inner.join(".claude"), "", &mut found);
    }
    folder(&at.config, "", &mut found);
    builtin::alias(&mut found);
    found.into_values().collect()
}

/// `skills/*/SKILL.md` and `commands/**/*.md` below `at`.
fn folder(at: &Path, prefix: &str, found: &mut BTreeMap<String, Skill>) {
    let mut take = |name: String, path: PathBuf| {
        let Ok(text) = std::fs::read_to_string(&path) else {
            return;
        };
        let page = Page::of(&text);
        let first = |body: &str| {
            body.lines()
                .map(|l| l.trim_start_matches('#').trim())
                .find(|l| !l.is_empty())
                .unwrap_or_default()
                .to_owned()
        };
        let skill = Skill {
            name: format!("{prefix}{name}"),
            about: page
                .text("description")
                .unwrap_or_else(|| first(&page.body)),
            path,
            offered: !page.is_on("disable-model-invocation"),
        };
        found.insert(skill.name.clone(), skill);
    };
    for entry in std::fs::read_dir(at.join("skills"))
        .into_iter()
        .flatten()
        .flatten()
    {
        let path = entry.path().join("SKILL.md");
        if path.is_file() {
            take(entry.file_name().to_string_lossy().into_owned(), path);
        }
    }
    let commands = at.join("commands");
    for path in super::markdown_in(&commands) {
        let inside = path
            .strip_prefix(&commands)
            .unwrap_or(&path)
            .with_extension("");
        let names: Vec<_> = inside.iter().map(|p| p.to_string_lossy()).collect();
        take(names.join(":"), path);
    }
}

/// The plugins that Claude Code has installed and the settings switch on.
#[must_use]
pub fn plugins(at: &Places, settings: &Settings) -> Vec<Plugin> {
    let file = at.config.join("plugins/installed_plugins.json");
    let Ok(Some(installed)) = json_file(&file) else {
        return vec![];
    };
    let place = |id: &str| {
        let entries = installed.get("plugins")?.get(id)?;
        let entry = entries.as_array().map_or(Some(entries), |all| all.last())?;
        let path = PathBuf::from(entry.get("installPath")?.as_str()?);
        path.is_dir().then_some(path)
    };
    settings
        .table("/enabledPlugins")
        .into_iter()
        .filter(|(_, on)| on.as_bool() == Some(true))
        .filter_map(|(id, _)| {
            Some(Plugin {
                at: place(&id)?,
                name: id.split_once('@').map_or(&*id, |(name, _)| name).to_owned(),
            })
        })
        .collect()
}

impl Skill {
    /// What is told to the model when it is used, with what was written after its name.
    pub fn text(&self, arguments: &str) -> std::io::Result<String> {
        let body = Page::of(&std::fs::read_to_string(&self.path)?).body;
        let base = self.path.parent().unwrap_or(&self.path);
        let body = body
            .replace("${CLAUDE_SKILL_DIR}", &base.to_string_lossy())
            .replace(
                "${CLAUDE_PLUGIN_ROOT}",
                &plugin_root(&self.path).to_string_lossy(),
            );
        let (body, placed) = with_arguments(&body, arguments);
        let mut text = format!(
            "The skill {}. Files it names are in {}.\n\n{}",
            self.name,
            base.display(),
            body.trim()
        );
        if !placed && !arguments.trim().is_empty() {
            text.push_str("\n\nARGUMENTS: ");
            text.push_str(arguments.trim());
        }
        Ok(text)
    }
}

/// The folder that holds `skills/` or `commands/`.
fn plugin_root(path: &Path) -> &Path {
    path.ancestors()
        .find(|a| {
            a.file_name()
                .is_some_and(|n| n == "skills" || n == "commands")
        })
        .and_then(Path::parent)
        .unwrap_or(path)
}

/// Fill in `$ARGUMENTS` and `$1` to `$9`; whether there was any.
fn with_arguments(body: &str, arguments: &str) -> (String, bool) {
    let mut out = String::with_capacity(body.len());
    let mut placed = false;
    let words: Vec<&str> = arguments.split_whitespace().collect();
    let mut rest = body;
    while let Some((before, after)) = rest.split_once('$') {
        out.push_str(before);
        let digit = after
            .chars()
            .next()
            .filter(|_| {
                !after
                    .get(1..2)
                    .is_some_and(|c| c.starts_with(|c: char| c.is_ascii_digit() || c == '.'))
            })
            .and_then(|c| c.to_digit(10))
            .filter(|d| *d > 0);
        if let Some(after) = after.strip_prefix("ARGUMENTS") {
            out.push_str(arguments.trim());
            placed = true;
            rest = after;
        } else if let Some(n) = digit {
            out.push_str(words.get(n as usize - 1).unwrap_or(&""));
            placed = true;
            rest = after.get(1..).unwrap_or_default();
        } else {
            out.push('$');
            rest = after;
        }
    }
    out.push_str(rest);
    (out, placed)
}

/// The first sentence, at most `max` bytes of it.
#[must_use]
pub fn first_sentence(text: &str, max: usize) -> String {
    let line = text.trim().lines().next().unwrap_or_default();
    let end = line.find(". ").map_or(line.len(), |n| n + 1);
    let sentence = line.get(..end).unwrap_or(line);
    if sentence.len() <= max {
        return sentence.to_owned();
    }
    let cut = sentence.floor_char_boundary(max.saturating_sub(3));
    format!("{}…", sentence.get(..cut).unwrap_or_default().trim_end())
}

/// How the reader of the list opens one of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Opens {
    /// Native: with its tool `more`.
    ByTool,
    /// Another agent, which has only the file.
    ByFile,
}

/// The list the model starts with: all names, and as much of each first sentence as fits.
#[must_use]
pub fn listed(skills: &[Skill], opens: Opens) -> String {
    let offered: Vec<&Skill> = skills.iter().filter(|s| s.offered).collect();
    let line = |s: &Skill, max: usize| {
        let at = match opens {
            Opens::ByTool => String::new(),
            Opens::ByFile => format!(" ({})", s.path.display()),
        };
        match max {
            0 => format!("- {}{at}\n", s.name),
            max => format!("- {}{at}: {}\n", s.name, first_sentence(&s.about, max)),
        }
    };
    let mut max = 300;
    loop {
        let text: String = offered.iter().map(|s| line(s, max)).collect();
        if text.len() <= LISTED || max == 0 {
            return text;
        }
        max = if max * 3 / 4 < ABOUT_MIN {
            0
        } else {
            max * 3 / 4
        };
    }
}

#[cfg(test)]
mod tests {
    use super::super::testkit::scratch;
    use super::*;

    #[test]
    fn the_persons_own_wins_and_a_plugins_has_its_name_in_front() {
        let at = scratch("");
        at.work(
            ".claude/skills/plan/SKILL.md",
            "---\ndescription: theirs\n---\nx",
        );
        at.work(".claude/commands/db/up.md", "Migrate $1 now.");
        at.config("skills/plan/SKILL.md", "---\ndescription: mine\n---\nx");
        at.config(
            "skills/quiet/SKILL.md",
            "---\ndescription: q\ndisable-model-invocation: true\n---\nx",
        );
        at.config(
            "plug/skills/go/SKILL.md",
            "---\ndescription: Goes. Far.\n---\nx",
        );
        let plugin = Plugin {
            name: "kit".to_owned(),
            at: at.places.config.join("plug"),
        };
        let skills = read(&at.places, &[plugin]);
        let names: Vec<(&str, &str)> = skills.iter().map(|s| (&*s.name, &*s.about)).collect();
        assert_eq!(
            names,
            [
                ("db:up", "Migrate $1 now."),
                ("kit:go", "Goes. Far."),
                ("plan", "mine"),
                ("quiet", "q")
            ]
        );
        assert_eq!(
            listed(&skills, Opens::ByTool),
            "- db:up: Migrate $1 now.\n- kit:go: Goes.\n- plan: mine\n"
        );
        let for_an_agent = listed(&skills, Opens::ByFile);
        let up = [".claude", "commands", "db", "up.md"];
        let up = up
            .into_iter()
            .fold(at.places.root.clone(), |at, one| at.join(one));
        let up = format!("- db:up ({}): Migrate $1 now.", up.display());
        assert_eq!(for_an_agent.lines().next(), Some(&*up));
        let text = skills.first().unwrap().text("users fast").unwrap();
        assert!(text.ends_with("Migrate users now."), "{text}");
        let text = skills.get(2).unwrap().text("a b").unwrap();
        assert!(text.ends_with("x\n\nARGUMENTS: a b"), "{text}");
    }

    #[test]
    fn a_price_is_no_argument() {
        assert_eq!(
            with_arguments("costs $10 or $1.50", "a"),
            ("costs $10 or $1.50".into(), false)
        );
    }

    #[test]
    fn a_long_list_keeps_every_name() {
        let skills: Vec<Skill> = (0..200)
            .map(|n| Skill {
                name: format!("skill-{n}"),
                about: "word ".repeat(80),
                path: PathBuf::new(),
                offered: true,
            })
            .collect();
        let text = listed(&skills, Opens::ByTool);
        assert!(text.len() <= LISTED, "{}", text.len());
        assert_eq!(text.lines().count(), 200);
    }
}
