//! A folder of a session with something in it.

use std::path::{Path, PathBuf};
use std::time::Duration;

use super::folder::Root;
use crate::native::undo::git;

pub fn of(dir: &tempfile::TempDir) -> (PathBuf, Root) {
    let at = dir.path().join("work");
    std::fs::create_dir_all(at.join("src/Ähnlich und mehr")).unwrap();
    for (path, text) in [
        ("src/Ähnlich und mehr/a b.rs", "fn a() {}"),
        ("zed.txt", "one"),
        ("Alpha.md", "two"),
        (".gitignore", "out/"),
        ("out/x", ""),
    ] {
        let path = at.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    let root = Root::of(&at).unwrap();
    (at, root)
}

pub fn git_in(at: &Path, args: &[&str]) {
    let who = ["-c", "user.name=x", "-c", "user.email=x@example.com"];
    assert!(
        git(at, &[&who, args].concat(), Duration::from_secs(20)).is_some(),
        "{args:?}"
    );
}
