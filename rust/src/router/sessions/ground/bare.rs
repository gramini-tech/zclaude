//! A folder of its own in which nothing came to lie goes with the last session that worked there.

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::model::env::Env;
use crate::model::paths::Home;
use crate::router::sessions::projects::{git, whole};
use crate::router::sessions::shelf;
use crate::session::ground;

/// Whether `folder` was made for one session of this machine.
fn is_own(env: &Env, folder: &Path) -> bool {
    let beside = whole(env, &ground::own("", &"".into()));
    folder.parent() == beside.parent() && ground::project_of(folder).is_none()
}

/// Whether nothing is there but what was made with it.
fn is_bare(folder: &Path) -> bool {
    let git_s = OsStr::new(".git");
    let holds = std::fs::read_dir(folder);
    let is_empty = holds.is_ok_and(|all| all.flatten().all(|one| one.file_name() == git_s));
    let is_first = || git(folder, &["rev-list", "--all", "--count"]).as_deref() == Some("1");
    is_empty && (!folder.join(git_s).exists() || is_first())
}

fn is_used(home: &Home, folder: &Path) -> bool {
    shelf::list(home).iter().any(|row| {
        let at = row.pointer("/opened/cwd").and_then(Value::as_str);
        at.is_some_and(|at| Path::new(at).starts_with(folder))
    })
}

/// Look after the `folders` of sessions that were removed.
pub(in crate::router::sessions) fn leave(
    home: &Home,
    env: &Env,
    folders: impl IntoIterator<Item = PathBuf>,
) {
    let folders: BTreeSet<PathBuf> = folders.into_iter().collect();
    let goes = |one: &&PathBuf| is_own(env, one) && is_bare(one) && !is_used(home, one);
    for folder in folders.iter().filter(goes) {
        if let Err(error) = std::fs::remove_dir_all(folder) {
            tracing::warn!(%error, "an empty folder of a session could not be removed");
        }
    }
}
