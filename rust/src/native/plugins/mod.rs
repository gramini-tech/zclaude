//! Plugins: skills, roles, hooks, servers and styles that come together. Native has those that Claude Code
//! installed, which it only reads, and those on its own list, which it fetches itself. Both kinds have
//! the form that Claude Code gave them.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::{Map, Value};

use super::boot::Places;
use super::boot::settings::{Level, Settings, json_file};
use list::{Kept, List};

mod brings;
pub mod desk;
mod fetch;
pub mod list;
mod parts;
mod policy;
mod serves;
mod setting;
mod shop;
mod source;

pub use setting::Setting;

/// What a plugin says of itself.
const MANIFEST: &str = ".claude-plugin/plugin.json";

/// A plugin that is here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plugin {
    /// What the lists know it by: `name@marketplace`, or a name alone.
    pub id: String,
    /// What stands before the names of its parts.
    pub name: String,
    pub at: PathBuf,
    /// Where it keeps what it makes, from one version to the next.
    pub data: PathBuf,
    /// Its manifest, with what its marketplace adds.
    says: Value,
    /// Its marketplace names the skills that are its: others in the folder are another's.
    has_named_skills: bool,
    settings: BTreeMap<String, Setting>,
}

/// The folder that is a plugin's own among those of others, by its whole name.
fn folder_of(id: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "_-".contains(c);
    id.replace(|c| !plain(c), "-")
}

/// The name in `name@marketplace`.
fn name_in(id: &str) -> &str {
    id.split_once('@').map_or(id, |(name, _)| name)
}

impl Plugin {
    /// The plugin in the folder `at`, with what its marketplace says of it and what the person has set.
    #[must_use]
    pub fn read(
        id: &str,
        (at, data): (PathBuf, PathBuf),
        entry: Option<&Value>,
        given: &Map<String, Value>,
    ) -> Self {
        let own = json_file(&at.join(MANIFEST)).ok().flatten();
        let says = parts::as_one(own, entry);
        let name = says.get("name").and_then(Value::as_str);
        let is_whole = |source: &Value| [Some("./"), Some(".")].contains(&source.as_str());
        let has_named_skills = entry.is_some_and(|entry| {
            entry.get("source").is_some_and(is_whole) && entry.get("skills").is_some()
        });
        Self {
            id: id.to_owned(),
            name: name.unwrap_or(name_in(id)).to_owned(),
            settings: setting::read(says.get("userConfig"), given),
            at,
            data,
            says,
            has_named_skills,
        }
    }

    /// What it is for, in its own words.
    #[must_use]
    pub fn about(&self) -> &str {
        let about = self.says.get("description").and_then(Value::as_str);
        about.unwrap_or_default()
    }
}

/// A plugin and how it stands here.
#[derive(Debug, Clone)]
pub struct Stands {
    pub plugin: Plugin,
    pub is_on: bool,
    /// On cdeck's own list, and not only on Claude Code's.
    pub is_ours: bool,
}

/// Who said whether a plugin is on.
struct Said<'a> {
    settings: &'a Settings,
    /// What all settings that count say together.
    table: Map<String, Value>,
    list: &'a List,
}

impl Said<'_> {
    /// Whoever looks after the machine has the last word; then the person, here; then the settings.
    fn is_on(&self, id: &str, is_ours: bool) -> bool {
        let managed = self.settings.layers.iter().rev();
        let managed = managed
            .filter(|layer| layer.level == Level::Managed)
            .find_map(|layer| layer.value.get("enabledPlugins")?.get(id)?.as_bool());
        let own = || self.list.plugins.get(id).and_then(|kept| kept.on);
        let set = || self.table.get(id).and_then(Value::as_bool);
        managed.or_else(own).or_else(set).unwrap_or(is_ours)
    }
}

/// Every plugin that is installed here, by its whole name.
#[must_use]
pub fn all(at: &Places, settings: &Settings) -> Vec<Stands> {
    let list = list::read(&at.home).unwrap_or_else(|why| {
        tracing::warn!(why, "cdeck's own plugins are left out");
        List::default()
    });
    let theirs = claude_codes(at);
    let said = Said {
        settings,
        table: settings.table("/enabledPlugins").into_iter().collect(),
        list: &list,
    };
    let ids: BTreeSet<&String> = list.plugins.keys().chain(theirs.keys()).collect();
    let one = |id: &String| {
        let kept = list.plugins.get(id);
        let ours = kept.and_then(|kept| Some((kept, kept.at.clone().filter(|at| at.is_dir())?)));
        let is_ours = ours.is_some();
        let plugin = match ours {
            Some((kept, folder)) => of_ours(id, kept, folder, at),
            None => of_theirs(id, theirs.get(id)?, kept, (at, settings)),
        };
        let is_on = said.is_on(id, is_ours);
        Some(Stands {
            plugin,
            is_on,
            is_ours,
        })
    };
    ids.into_iter().filter_map(one).collect()
}

/// Those that are on.
#[must_use]
pub fn on(at: &Places, settings: &Settings) -> Vec<Arc<Plugin>> {
    let all = all(at, settings).into_iter();
    all.filter(|one| one.is_on)
        .map(|one| Arc::new(one.plugin))
        .collect()
}

/// Those that the settings switch on and nobody has installed here.
#[must_use]
pub fn missing(at: &Places, settings: &Settings) -> Vec<String> {
    let here = all(at, settings);
    let is_here = |id: &str| here.iter().any(|one| one.plugin.id == id);
    let wanted = settings.table("/enabledPlugins").into_iter();
    wanted
        .filter(|(id, on)| on.as_bool() == Some(true) && !is_here(id))
        .map(|(id, _)| id)
        .collect()
}

fn of_ours(id: &str, kept: &Kept, folder: PathBuf, at: &Places) -> Plugin {
    let data = list::data(&at.home, id);
    Plugin::read(id, (folder, data), kept.entry.as_ref(), &kept.options)
}

fn of_theirs(
    id: &str,
    folder: &Path,
    kept: Option<&Kept>,
    (at, settings): (&Places, &Settings),
) -> Plugin {
    let data = at.config.join("plugins/data").join(folder_of(id));
    let set = settings.persons("/pluginConfigs");
    let set = set.and_then(|all| all.get(id)?.get("options")?.as_object());
    let mut options = set.cloned().unwrap_or_default();
    options.extend(kept.map(|kept| kept.options.clone()).unwrap_or_default());
    // Only there does its marketplace count, whose list may be long.
    let entry = (!folder.join(MANIFEST).is_file()).then(|| shop::entry_of_claude_codes(at, id));
    let entry = entry.flatten();
    Plugin::read(id, (folder.to_owned(), data), entry.as_ref(), &options)
}

/// The folders of those that Claude Code has installed, for everything or for this project.
fn claude_codes(at: &Places) -> BTreeMap<String, PathBuf> {
    let file = at.config.join("plugins/installed_plugins.json");
    let installed = json_file(&file).ok().flatten().unwrap_or_default();
    let is_for_here = |entry: &&Value| {
        let project = entry.get("projectPath").and_then(Value::as_str);
        project.is_none_or(|project| Path::new(project) == at.root)
    };
    let place = |entries: &Value| {
        let all = entries
            .as_array()
            .map_or(std::slice::from_ref(entries), Vec::as_slice);
        let entry = all.iter().rfind(is_for_here)?;
        let path = PathBuf::from(entry.get("installPath")?.as_str()?);
        path.is_dir().then_some(path)
    };
    let all = installed.get("plugins").and_then(Value::as_object);
    let all = all.into_iter().flatten();
    all.filter_map(|(id, entries)| Some((id.clone(), place(entries)?)))
        .collect()
}

#[cfg(test)]
pub(crate) fn in_folder(id: &str, at: PathBuf, data: PathBuf) -> Arc<Plugin> {
    Arc::new(Plugin::read(id, (at, data), None, &Map::new()))
}

#[cfg(test)]
mod tests;
