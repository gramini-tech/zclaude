//! What has changed on the disk since a language server was told last: commands write files too, and
//! a server that does not hear of them finds errors that are none.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use ignore::WalkBuilder;
use serde_json::{Value, json};
use url::Url;

/// In a larger project a server knows as much as it finds out itself.
const FILES: usize = 50_000;
const FIRST: usize = 10_000;

/// When a file changed last, and how long it is.
pub type Stamp = (Option<SystemTime>, u64);

/// Blocking.
#[must_use]
pub fn stamp(path: &Path) -> Option<Stamp> {
    let of = std::fs::metadata(path).ok()?;
    Some((of.modified().ok(), of.len()))
}

/// The ending of a file's name, as those who know languages write it: with its dot.
#[must_use]
pub fn ending(path: &Path) -> Option<String> {
    Some(format!(".{}", path.extension()?.to_str()?))
}

/// The files of a project that a server knows about.
pub type Seen = HashMap<PathBuf, Stamp>;

/// Those below `root` with one of `endings`, but not what git ignores. Blocking.
#[must_use]
pub fn look(root: &Path, endings: &[String]) -> Seen {
    let is_ours = |path: &Path| ending(path).is_some_and(|its| endings.contains(&its));
    let all = WalkBuilder::new(root).require_git(false).build().flatten();
    all.map(ignore::DirEntry::into_path)
        .filter(|path| is_ours(path))
        .take(FILES)
        .filter_map(|path| Some((path.clone(), stamp(&path)?)))
        .collect()
}

/// Whether there is such a file among the first of `root`: a folder may hold a whole machine.
/// Blocking.
#[must_use]
pub fn has(root: &Path, endings: &[String]) -> bool {
    let all = WalkBuilder::new(root).require_git(false).build().flatten();
    all.take(FIRST)
        .any(|entry| ending(entry.path()).is_some_and(|its| endings.contains(&its)))
}

/// What is to be told, as the protocol has it: 1 is new, 2 is changed, 3 is gone.
#[must_use]
pub fn news(was: &Seen, now: &Seen) -> Vec<Value> {
    let tell = |path: &PathBuf, kind: u8| {
        let uri = Url::from_file_path(path).ok()?;
        Some(json!({ "uri": uri.as_str(), "type": kind }))
    };
    let new = now.iter().filter_map(|(path, stamp)| match was.get(path) {
        None => tell(path, 1),
        Some(old) if old != stamp => tell(path, 2),
        Some(_) => None,
    });
    let gone = was.keys().filter(|path| !now.contains_key(*path));
    new.chain(gone.filter_map(|path| tell(path, 3))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_commands_make_change_and_remove_is_told_and_what_git_ignores_is_not() {
        let dir = tempfile::tempdir().unwrap();
        let root = crate::model::spelling::real(dir.path()).unwrap();
        let write = |name: &str, text: &str| std::fs::write(root.join(name), text).unwrap();
        write(".gitignore", "made.go\n");
        write("a.go", "a");
        write("b.go", "b");
        write("notes.md", "n");
        let endings = [".go".to_owned()];
        let was = look(&root, &endings);
        assert_eq!(was.len(), 2);
        assert_eq!(news(&was, &look(&root, &endings)), Vec::<Value>::new());
        write("a.go", "longer");
        write("c.go", "c");
        write("made.go", "m");
        std::fs::remove_file(root.join("b.go")).unwrap();
        let mut told: Vec<(String, u64)> = news(&was, &look(&root, &endings))
            .iter()
            .map(|one| {
                let uri = one["uri"].as_str().unwrap();
                let name = uri.rsplit('/').next().unwrap().to_owned();
                (name, one["type"].as_u64().unwrap())
            })
            .collect();
        told.sort();
        let told: Vec<(&str, u64)> = told.iter().map(|(n, k)| (n.as_str(), *k)).collect();
        assert_eq!(told, [("a.go", 2), ("b.go", 3), ("c.go", 1)]);
    }
}
