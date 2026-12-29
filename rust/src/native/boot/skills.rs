//! Skills and commands: what a person keeps written down for a kind of work. The model is given
//! their names and first sentences; the text comes when one is used.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use super::Places;
use super::form::Form;
use super::front::Page;
use super::settings::{Settings, json_file};
use crate::native::opinion::builtin;

pub mod fill;

use fill::{Around, with_arguments};

/// For all of them together in the frozen prefix.
const LISTED: usize = 6000;
/// The least that is said about one, before the list has only names.
const ABOUT_MIN: usize = 40;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Skill {
    pub name: String,
    /// When to use it, in its own words.
    pub about: String,
    pub path: PathBuf,
    /// Whether the model may choose it; otherwise only the person does.
    pub offered: bool,
    /// Only the model chooses it: the person is not shown it among their commands.
    pub is_hidden: bool,
    /// What the person may write after its name.
    pub takes: String,
    /// Where the plugin that brought it keeps what it makes.
    pub data: PathBuf,
}

/// An installed plugin that is switched on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plugin {
    pub name: String,
    pub at: PathBuf,
    /// Where it keeps what it makes, from one version to the next.
    pub data: PathBuf,
}

/// The folder of a plugin under `plugins/data`, by its whole name.
fn folder_of(id: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "_-".contains(c);
    id.replace(|c| !plain(c), "-")
}

/// Every skill and command by name; of two with one name the person's own wins.
#[must_use]
pub fn read(at: &Places, plugins: &[Plugin], settings: &Settings) -> Vec<Skill> {
    let mut found = BTreeMap::new();
    folder(&at.home, "", &mut found);
    for plugin in plugins {
        let prefix = format!("{}:", plugin.name);
        folder(&plugin.at, &prefix, &mut found);
        let its = found.values_mut().filter(|s| s.name.starts_with(&prefix));
        its.for_each(|skill| skill.data.clone_from(&plugin.data));
    }
    for inner in at.folders() {
        folder(&inner.join(".agents"), "", &mut found);
        folder(&inner.join(".claude"), "", &mut found);
    }
    folder(&at.config, "", &mut found);
    builtin::alias(&mut found);
    for (name, how) in settings.table("/skillOverrides") {
        shown_as(&name, how.as_str().unwrap_or_default(), &mut found);
    }
    found.into_values().collect()
}

/// Show a skill as the settings want it shown.
fn shown_as(name: &str, how: &str, found: &mut BTreeMap<String, Skill>) {
    if how == "off" {
        found.remove(name);
    }
    let Some(skill) = found.get_mut(name) else {
        return;
    };
    match how {
        "name-only" => skill.about.clear(),
        "user-invocable-only" => skill.offered = false,
        _ => {}
    }
}

/// What it is for, when, and for which files.
fn about(page: &Page) -> Option<String> {
    let mut about = page.text("description")?;
    if let Some(when) = page.text("when_to_use") {
        about = format!("{} {when}", about.trim_end());
    }
    let paths = page.list("paths");
    if !paths.is_empty() {
        about = format!("For {}: {about}", paths.join(", "));
    }
    Some(about)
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
            about: about(&page).unwrap_or_else(|| first(&page.body)),
            path,
            offered: !page.is_on("disable-model-invocation"),
            is_hidden: page
                .text("user-invocable")
                .is_some_and(|word| word == "false"),
            takes: page.text("argument-hint").unwrap_or_default(),
            data: PathBuf::new(),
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
                data: at.config.join("plugins/data").join(folder_of(&id)),
                name: id.split_once('@').map_or(&*id, |(name, _)| name).to_owned(),
            })
        })
        .collect()
}

impl Skill {
    fn page(&self) -> std::io::Result<Page> {
        Ok(Page::of(&std::fs::read_to_string(&self.path)?))
    }

    /// What it asks for beside its text.
    pub fn form(&self) -> std::io::Result<Form> {
        Ok(Form::of(&self.page()?))
    }

    /// What is told to the model when it is used in `around`, with what was written after its name.
    pub fn text(&self, arguments: &str, around: &Around) -> std::io::Result<String> {
        let page = self.page()?;
        let base = self.path.parent().unwrap_or(&self.path);
        let names = Form::of(&page).names;
        let (mut body, has_any) = with_arguments(&page.body, arguments, &names);
        for (name, value) in [
            ("SKILL_DIR", base.to_string_lossy()),
            ("PLUGIN_ROOT", plugin_root(&self.path).to_string_lossy()),
            ("PLUGIN_DATA", self.data.to_string_lossy()),
            ("PROJECT_DIR", around.root.to_string_lossy()),
            ("SESSION_ID", around.session.as_str().into()),
            ("EFFORT", around.effort.as_str().into()),
        ] {
            body = body.replace(&format!("${{CLAUDE_{name}}}"), &value);
        }
        let mut text = format!(
            "The skill {}. Files it names are in {}.\n\n{}",
            self.name,
            base.display(),
            body.trim()
        );
        if !has_any && !arguments.trim().is_empty() {
            text.push_str("\n\nARGUMENTS: ");
            text.push_str(arguments.trim());
        }
        Ok(text)
    }

    /// The folder that its files are in, where a plugin or a person's folder is one whole.
    #[must_use]
    pub fn root(&self) -> &Path {
        plugin_root(&self.path)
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
            _ if max == 0 || s.about.is_empty() => format!("- {}{at}\n", s.name),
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
        at.work(".claude/commands/db/up.md", "Migrate $0 now.");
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
            data: at.places.config.join("plugins/data/kit-shop"),
        };
        let skills = read(&at.places, &[plugin], &Settings::default());
        let names: Vec<(&str, &str)> = skills.iter().map(|s| (&*s.name, &*s.about)).collect();
        assert_eq!(
            names,
            [
                ("db:up", "Migrate $0 now."),
                ("kit:go", "Goes. Far."),
                ("plan", "mine"),
                ("quiet", "q")
            ]
        );
        assert_eq!(
            listed(&skills, Opens::ByTool),
            "- db:up: Migrate $0 now.\n- kit:go: Goes.\n- plan: mine\n"
        );
        let for_an_agent = listed(&skills, Opens::ByFile);
        let up = [".claude", "commands", "db", "up.md"];
        let up = up
            .into_iter()
            .fold(at.places.root.clone(), |at, one| at.join(one));
        let up = format!("- db:up ({}): Migrate $0 now.", up.display());
        assert_eq!(for_an_agent.lines().next(), Some(&*up));
        let text = skills
            .first()
            .unwrap()
            .text("users fast", &Around::default())
            .unwrap();
        assert!(text.ends_with("Migrate users now."), "{text}");
        let text = skills
            .get(2)
            .unwrap()
            .text("a b", &Around::default())
            .unwrap();
        assert!(text.ends_with("x\n\nARGUMENTS: a b"), "{text}");
    }

    #[test]
    fn a_long_list_keeps_every_name() {
        let skills: Vec<Skill> = (0..200)
            .map(|n| Skill {
                name: format!("skill-{n}"),
                about: "word ".repeat(80),
                offered: true,
                ..Skill::default()
            })
            .collect();
        let text = listed(&skills, Opens::ByTool);
        assert!(text.len() <= LISTED, "{}", text.len());
        assert_eq!(text.lines().count(), 200);
    }
}
