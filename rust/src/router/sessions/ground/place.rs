//! What a folder is, before anything is made in it: `GET folder?at=`.

use std::path::{Component, Path, PathBuf};

use serde::Serialize;

use super::first::{Holds, Left};
use crate::model::env::Env;
use crate::model::spelling::real;
use crate::router::sessions::projects::{git, origin_of, person, whole};

/// Folders of the system. Who works as its administrator could write there.
const SYSTEM: [&str; 16] = [
    "/System",
    "/Library",
    "/Applications",
    "/usr",
    "/bin",
    "/sbin",
    "/lib",
    "/lib64",
    "/etc",
    "/private/etc",
    "/boot",
    "/dev",
    "/proc",
    "/sys",
    "/run",
    "/snap",
];
/// Variables that name those of Windows.
const SYSTEM_IN: [&str; 4] = [
    "SystemRoot",
    "ProgramFiles",
    "ProgramFiles(x86)",
    "ProgramData",
];
/// In the person's folder: what holds keys.
const KEYS: [&str; 3] = [".ssh", ".gnupg", ".cdeck"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Is {
    /// Nothing is there yet, or an empty folder.
    Free,
    Folder,
    Git,
    /// Nobody works there, and `why` says it.
    Shut,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct Place {
    pub is: Is,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    /// How many files the first check-in would take.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub files: Option<u64>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub out: Vec<Left>,
    /// Its remote.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
}

impl Place {
    const fn plain(is: Is) -> Self {
        Self {
            is,
            why: None,
            files: None,
            out: Vec::new(),
            from: None,
        }
    }

    /// The folder that `named` means on this machine, and what it is.
    #[must_use]
    pub fn of(env: &Env, named: &Path) -> (PathBuf, Self) {
        let folder: PathBuf = whole(env, named).components().collect();
        let why = against(env, &folder);
        let place = why.map_or_else(
            || Self::lies(&folder),
            |why| Self {
                why: Some(why),
                ..Self::plain(Is::Shut)
            },
        );
        (folder, place)
    }

    fn lies(folder: &Path) -> Self {
        let is_git = folder.join(".git").exists();
        let git = is_git.then(|| Self {
            from: origin_of(folder).map(|origin| origin.url),
            ..Self::plain(Is::Git)
        });
        git.unwrap_or_else(|| Self::with(Holds::of(folder)))
    }

    /// Without git.
    fn with(holds: Holds) -> Self {
        let (is, files) = match holds.files {
            0 if holds.out.is_empty() => (Is::Free, None),
            files => (Is::Folder, Some(files)),
        };
        Self {
            is,
            why: None,
            files,
            out: holds.out,
            from: None,
        }
    }
}

/// The folder itself where it is there, else the nearest above it that is.
fn nearest(folder: &Path) -> PathBuf {
    let there = folder.ancestors().find(|at| at.exists());
    let there = there.unwrap_or(folder);
    real(there).unwrap_or_else(|_| there.to_owned())
}

/// Where `folder` lies, or would, with every link above it followed.
fn resolved(folder: &Path) -> PathBuf {
    let there = folder.ancestors().find(|at| at.exists());
    let rest = there.and_then(|there| folder.strip_prefix(there).ok());
    nearest(folder).join(rest.unwrap_or_else(|| Path::new("")))
}

/// What keeps anybody from working in `folder`.
fn against(env: &Env, folder: &Path) -> Option<String> {
    let by_name = by_its_name(folder);
    by_name
        .or_else(|| by_its_place(env, folder))
        .or_else(|| by_what_is_there(env, folder))
}

fn by_its_name(folder: &Path) -> Option<String> {
    if !folder.is_absolute() {
        return Some("Write the whole path, from ~/ or the root on.".to_owned());
    }
    let climbs = folder.components().any(|part| part == Component::ParentDir);
    climbs.then(|| "Write the path without `..`.".to_owned())
}

fn by_its_place(env: &Env, folder: &Path) -> Option<String> {
    // A link among the folders above it leads somewhere else than its name says.
    let lies = resolved(folder);
    let is_in = |one: &Path| folder.starts_with(one) || lies.starts_with(one);
    let windows = SYSTEM_IN.iter().filter_map(|name| env.get(name));
    let mut system = SYSTEM
        .iter()
        .map(PathBuf::from)
        .chain(windows.map(PathBuf::from));
    if system.any(|one| is_in(&one)) {
        return Some("That folder belongs to the system.".to_owned());
    }
    let person = person(env).map(|at| real(&at).unwrap_or(at))?;
    let is_whole = folder.exists() && person.starts_with(&lies);
    if is_whole {
        return Some("That is a whole home folder. Name one inside it.".to_owned());
    }
    let holds_keys = KEYS.iter().any(|name| is_in(&person.join(name)));
    holds_keys.then(|| "That folder holds keys.".to_owned())
}

fn by_what_is_there(env: &Env, folder: &Path) -> Option<String> {
    if folder.exists() && !folder.is_dir() {
        return Some("That is a file.".to_owned());
    }
    let near = nearest(folder);
    let top = git(&near, &["rev-parse", "--show-toplevel"]).map(PathBuf::from);
    let top = top.map(|top| real(&top).unwrap_or(top))?;
    // Some keep the settings in their home folder under git: what lies below is no part of that.
    let is_home = person(env)
        .and_then(|at| real(&at).ok())
        .is_some_and(|at| at == top);
    let is_its_own = folder.exists() && top == near;
    (!is_home && !is_its_own).then(|| {
        format!(
            "It lies in the repository {}. Name that one.",
            top.display()
        )
    })
}
