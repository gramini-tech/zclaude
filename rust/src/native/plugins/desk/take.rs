//! Putting a plugin that was fetched where it stays, and writing it down.

use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use super::super::fetch::copied;
use super::super::list::{self, Kept};
use super::super::source::Source;
use super::super::{MANIFEST, Plugin};
use crate::model::time::now_ms;

/// A plugin that is to be here.
#[derive(Clone)]
pub(super) struct New {
    pub id: String,
    pub source: Source,
    /// What its marketplace says of it.
    pub entry: Option<Value>,
}

/// Whether something in the folder is a plugin's.
fn is_plugin(plugin: &Plugin) -> bool {
    let has_manifest = plugin.at.join(MANIFEST).is_file();
    has_manifest
        || !plugin.skills().is_empty()
        || !plugin.commands().is_empty()
        || !plugin.agents().is_empty()
        || !plugin.servers().is_empty()
        || plugin.at.join("hooks/hooks.json").is_file()
}

/// Versions that no session begins with any more are taken away: all but the one that is `now` and
/// the one `before`, which may still be at work.
fn clean(folder: &Path, now: &Path, before: Option<&PathBuf>) {
    let all = std::fs::read_dir(folder).into_iter().flatten().flatten();
    let all = all.map(|entry| entry.path());
    for old in all.filter(|at| at != now && Some(at) != before) {
        let _ = std::fs::remove_dir_all(old);
    }
}

/// The name of a plugin that comes from no marketplace: what it calls itself, or its folder.
pub(super) fn own_name(folder: &Path, source: &Source) -> String {
    let plugin = Plugin::read("", (folder.to_owned(), PathBuf::new()), None, &Map::new());
    let words = source.words();
    let words = words.split(['#', ' ', '?']).next().unwrap_or_default();
    let last = words.trim_end_matches('/').rsplit(['/', ':', '\\']).next();
    let last = last.unwrap_or_default();
    let last = [".git", ".zip"]
        .iter()
        .fold(last, |name, end| name.trim_end_matches(end));
    if plugin.name.is_empty() {
        last.to_owned()
    } else {
        plugin.name
    }
}

/// The folder in which the version stays that lies in `folder`, in what was fetched as `root`.
fn stays(new: &New, folder: PathBuf, root: &Path, versions: &Path) -> Result<PathBuf, String> {
    if matches!(new.source, Source::Folder { .. }) {
        return Ok(folder);
    }
    let part = versions.join(format!("part-{}", std::process::id()));
    let at = versions.join(copied(&folder, root, &part)?);
    if !at.is_dir() {
        std::fs::rename(&part, &at).map_err(|error| error.to_string())?;
    }
    Ok(at)
}

fn none_there(source: &Source) -> String {
    format!(
        "There is no plugin in {}: it has no {MANIFEST}, and no skills, roles, hooks or servers.",
        source.words()
    )
}

/// Take over the plugin that lies in `folder`, in what was fetched as `root`. Blocking.
pub(super) fn taken(
    home: &Path,
    new: &New,
    folder: PathBuf,
    root: &Path,
) -> Result<Plugin, String> {
    let versions = list::versions(home, &new.id);
    let at = stays(new, folder, root, &versions)?;
    let known = list::read(home)?.plugins.remove(&new.id);
    let known = known.unwrap_or_default();
    let data = list::data(home, &new.id);
    let entry = new.entry.as_ref();
    let plugin = Plugin::read(&new.id, (at.clone(), data.clone()), entry, &known.options);
    let old = known.at.clone();
    if !is_plugin(&plugin) {
        clean(&versions, old.as_deref().unwrap_or(&versions), None);
        return Err(none_there(&new.source));
    }
    let _ = std::fs::create_dir_all(&data);
    let begins_off = plugin.begins_off() && old.is_none();
    let kept = Kept {
        source: Some(new.source.clone()),
        at: Some(at.clone()),
        got_ms: Some(now_ms()),
        on: known.on.or(begins_off.then_some(false)),
        entry: new.entry.clone(),
        options: known.options,
    };
    list::change(home, |list| list.plugins.insert(new.id.clone(), kept))?;
    clean(&versions, &at, old.as_ref());
    Ok(plugin)
}
