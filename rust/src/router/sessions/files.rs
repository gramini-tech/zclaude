//! The files of a session's folder, as they are offered to somebody who types `@` and a few letters.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use ignore::{DirEntry, WalkBuilder, WalkState};
use serde_json::json;

mod fit;
mod folder;
pub(super) mod shown;
#[cfg(test)]
mod testkit;
mod tree;

use self::fit::best;
use super::{Sessions, locked};
use crate::model::api::Reply;
use crate::session::ids::SessionId;
use crate::session::log;

/// A folder is read for no longer than this: what was not found by then is not offered.
const READS: Duration = Duration::from_millis(700);
/// What was read counts for this long, which is about how long a name is typed.
const FRESH: Duration = Duration::from_secs(10);

/// The folder that was read last.
#[derive(Debug, Default)]
pub(super) struct Found(Mutex<Option<Folder>>);

#[derive(Debug, Clone)]
struct Folder {
    at: PathBuf,
    read: Instant,
    /// Below the folder, with `/` between the names and at the end of a folder's.
    paths: Arc<Vec<String>>,
}

impl Found {
    fn of(&self, at: &Path) -> Arc<Vec<String>> {
        let known = locked(&self.0).clone();
        let known = known.filter(|folder| folder.at == at && folder.read.elapsed() < FRESH);
        if let Some(folder) = known {
            return folder.paths;
        }
        let paths = Arc::new(paths(at));
        *locked(&self.0) = Some(Folder {
            at: at.to_owned(),
            read: Instant::now(),
            paths: Arc::clone(&paths),
        });
        paths
    }
}

/// Everything below `at` that git would not pass over. A name with a space in it cannot be written
/// after an `@`, so it is not offered.
fn paths(at: &Path) -> Vec<String> {
    let found = Mutex::new(Vec::new());
    let until = Instant::now() + READS;
    let mut walk = WalkBuilder::new(at);
    walk.hidden(false)
        .filter_entry(|entry| entry.file_name() != ".git");
    walk.build_parallel().run(|| {
        Box::new(|entry| {
            if let Ok(entry) = entry {
                locked(&found).extend(named(&entry, at));
            }
            if Instant::now() < until {
                WalkState::Continue
            } else {
                WalkState::Quit
            }
        })
    });
    found.into_inner().unwrap_or_else(PoisonError::into_inner)
}

/// A path as it is offered.
fn named(entry: &DirEntry, at: &Path) -> Option<String> {
    let path = entry.path().strip_prefix(at).ok()?.to_str()?;
    let is_nameable = !path.is_empty() && !path.contains(char::is_whitespace);
    let is_folder = entry.file_type().is_some_and(|kind| kind.is_dir());
    let end = if is_folder { "/" } else { "" };
    is_nameable.then(|| format!("{}{end}", path.replace('\\', "/")))
}

impl Sessions {
    /// The files of a session's folder that `like` may mean, the likeliest first.
    pub fn files(&self, id: &SessionId, like: &str) -> Reply {
        let (opened, _) = log::ends(&log::dir_of(&self.home, id)?, 0)?;
        let paths = self.files.of(&opened.cwd);
        Ok(json!({ "files": best(&paths, like) }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_git_passes_over_and_names_with_spaces_are_not_offered() {
        let dir = tempfile::tempdir().unwrap();
        let at = dir.path();
        for folder in [".git", "out", ".github"] {
            std::fs::create_dir(at.join(folder)).unwrap();
            std::fs::write(at.join(folder).join("x.yml"), "").unwrap();
        }
        std::fs::write(at.join(".gitignore"), "out/\n").unwrap();
        std::fs::write(at.join("two words.txt"), "").unwrap();
        let mut found = paths(at);
        found.sort();
        assert_eq!(found, [".github/", ".github/x.yml", ".gitignore"]);
        let kept = Found::default();
        let first = kept.of(at);
        std::fs::write(at.join("later.txt"), "").unwrap();
        assert!(
            Arc::ptr_eq(&first, &kept.of(at)),
            "read once while a name is typed"
        );
    }
}
