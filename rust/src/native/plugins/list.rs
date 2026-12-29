//! cdeck's own list of plugins and marketplaces, `plugins/plugins.json` in its folder, and the
//! folders beside it: what was fetched, and what the plugins keep.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::folder_of;
use super::source::Source;
use crate::model::store::{self, Read};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct List {
    #[serde(default)]
    pub markets: BTreeMap<String, Market>,
    #[serde(default)]
    pub plugins: BTreeMap<String, Kept>,
}

/// A marketplace: a list of plugins, and where it comes from.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Market {
    pub source: Source,
    /// Where it lies here.
    pub at: PathBuf,
    pub got_ms: i64,
}

/// What is known of a plugin. One of Claude Code's is here with what the person switched or set.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Kept {
    /// Where it comes from, when it is no marketplace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<Source>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub got_ms: Option<i64>,
    /// `None`: as the settings say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<bool>,
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub options: Map<String, Value>,
    /// What its marketplace says of it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry: Option<Value>,
}

fn own(home: &Path) -> PathBuf {
    home.join("plugins")
}

/// The list's file, in cdeck's folder `home`.
#[must_use]
pub fn file(home: &Path) -> PathBuf {
    own(home).join("plugins.json")
}

/// Where what was fetched is.
#[must_use]
pub fn folder(home: &Path) -> PathBuf {
    own(home).join("fetched")
}

/// Where a plugin's versions are.
pub(super) fn versions(home: &Path, id: &str) -> PathBuf {
    folder(home).join(folder_of(id))
}

/// Where a marketplace is, by its name.
pub(super) fn market(home: &Path, name: &str) -> PathBuf {
    own(home).join("marketplaces").join(folder_of(name))
}

/// Where a plugin keeps what it makes.
pub(super) fn data(home: &Path, id: &str) -> PathBuf {
    own(home).join("data").join(folder_of(id))
}

/// The list as it is now.
///
/// # Errors
///
/// It is there and not read.
pub fn read(home: &Path) -> Result<List, String> {
    let file = file(home);
    let not_read = |why: String| format!("{} is not read ({why})", file.display());
    match store::read_json(&file) {
        Read::Missing => Ok(List::default()),
        Read::Json(all) => serde_json::from_value(all).map_err(|error| not_read(error.to_string())),
        Read::Unreadable(why) => Err(not_read(why)),
    }
}

/// Change the list. It may hold a secret that a plugin needs.
///
/// # Errors
///
/// It is not read or not written.
pub(super) fn change<R>(home: &Path, work: impl FnOnce(&mut List) -> R) -> Result<R, String> {
    let mut list = read(home)?;
    let done = work(&mut list);
    store::write_json_atomic(&file(home), &list, 0o600).map_err(|error| error.to_string())?;
    Ok(done)
}
