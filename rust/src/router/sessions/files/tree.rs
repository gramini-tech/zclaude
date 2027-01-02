//! What lies in one folder of a session's.

use std::collections::HashSet;
use std::ffi::OsString;
use std::fs::{DirEntry, Metadata};
use std::path::Path;

use ignore::WalkBuilder;
use serde::Serialize;

use super::folder::{Root, not_there};
use crate::model::api::ApiError;
use crate::model::spelling::real;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
enum Is {
    Folder,
    File,
    /// A link that leads out of the folder, or nowhere.
    Link,
    /// A socket, a pipe or a device.
    Other,
}

impl Is {
    fn of(known: &Metadata) -> Self {
        if known.is_dir() {
            Self::Folder
        } else if known.is_file() {
            Self::File
        } else {
            Self::Other
        }
    }
}

/// What a file holds. Of a folder each system says something else, and nothing of what is in it.
fn size_of(known: &Metadata) -> Option<u64> {
    known.is_file().then_some(known.len())
}

/// What lies in a folder. Folders come first, and names are in the order of the alphabet.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub(super) struct Lies {
    kind: Is,
    #[serde(skip)]
    sorted: String,
    name: String,
    /// Of a file.
    #[serde(skip_serializing_if = "Option::is_none")]
    size: Option<u64>,
    /// Where a link leads.
    #[serde(skip_serializing_if = "Option::is_none")]
    out: Option<String>,
    /// Git passes over it.
    ignored: bool,
}

impl Root {
    fn lies(&self, entry: &DirEntry, seen: &HashSet<OsString>) -> Option<Lies> {
        let known = entry.metadata().ok()?;
        let name = entry.file_name();
        let ignored = !seen.contains(&name);
        let (kind, size, out) = if known.is_symlink() {
            self.leads(&entry.path())
        } else {
            (Is::of(&known), size_of(&known), None)
        };
        let name = name.to_string_lossy().into_owned();
        Some(Lies {
            kind,
            sorted: name.to_lowercase(),
            name,
            size,
            out,
            ignored,
        })
    }

    /// What a link is: that to which it leads, where that lies in the folder.
    fn leads(&self, link: &Path) -> (Is, Option<u64>, Option<String>) {
        let to = real(link).ok();
        let known = to.as_ref().filter(|to| to.starts_with(&self.0));
        if let Some(known) = known.and_then(|to| to.metadata().ok()) {
            return (Is::of(&known), size_of(&known), None);
        }
        let to = to.or_else(|| std::fs::read_link(link).ok());
        let to = to.map(|to| to.display().to_string());
        (Is::Link, None, to)
    }

    pub(super) fn tree(&self, at: &str) -> Result<Vec<Lies>, ApiError> {
        let folder = self.place(at)?;
        let mut walk = WalkBuilder::new(&folder);
        let walk = walk.hidden(false).max_depth(Some(1)).build();
        let seen = walk.flatten().map(|entry| entry.file_name().to_owned());
        let seen: HashSet<OsString> = seen.collect();
        let all = std::fs::read_dir(&folder).map_err(|_| not_there(at))?;
        let all = all.flatten().filter(|entry| entry.file_name() != ".git");
        let mut all: Vec<Lies> = all.filter_map(|entry| self.lies(&entry, &seen)).collect();
        all.sort_unstable();
        Ok(all)
    }
}

#[cfg(test)]
mod tests {
    use super::super::testkit::{git_in, of};
    use super::*;
    use crate::model::api::ErrorKind;

    fn names(all: &[Lies]) -> Vec<&str> {
        all.iter().map(|one| one.name.as_str()).collect()
    }

    #[test]
    fn a_folder_is_listed_and_nothing_outside_it_is_reached() {
        let dir = tempfile::tempdir().unwrap();
        let (at, root) = of(&dir);
        std::fs::write(dir.path().join("secret"), "s").unwrap();
        git_in(&at, &["init", "-q"]);
        let all = root.tree("").unwrap();
        let names_of = ["out", "src", ".gitignore", "Alpha.md", "zed.txt"];
        assert_eq!(names(&all), names_of);
        assert!(all[0].ignored && !all[1].ignored);
        assert_eq!((all[4].kind, all[4].size), (Is::File, Some(3)));
        assert_eq!(
            names(&root.tree("src/Ähnlich und mehr").unwrap()),
            ["a b.rs"]
        );
        for wrong in ["..", "src/../..", "../secret", "/etc", "src/../../secret"] {
            assert!(root.tree(wrong).is_err(), "{wrong}");
            let why = root.file(wrong).err().unwrap();
            assert_eq!(why.kind, ErrorKind::Invalid, "{wrong}");
        }
        assert_eq!(root.file("gone").err().unwrap().kind, ErrorKind::NotFound);
        assert!(root.file("src").is_err(), "a folder is no file");
    }

    #[cfg(unix)]
    #[test]
    fn a_link_that_leads_out_is_named_and_not_followed() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let (at, root) = of(&dir);
        let secret = dir.path().join("secret");
        std::fs::write(&secret, "s").unwrap();
        symlink(&secret, at.join("out.txt")).unwrap();
        symlink(dir.path(), at.join("up")).unwrap();
        symlink("zed.txt", at.join("in.txt")).unwrap();
        let all = root.tree("").unwrap();
        let of = |name: &str| all.iter().find(|one| one.name == name).unwrap();
        assert_eq!((of("out.txt").kind, of("up").kind), (Is::Link, Is::Link));
        assert!(of("out.txt").out.as_ref().unwrap().ends_with("secret"));
        assert_eq!((of("in.txt").kind, of("in.txt").size), (Is::File, Some(3)));
        assert!(root.file("in.txt").is_ok());
        for wrong in ["out.txt", "up/secret", "up"] {
            assert!(root.file(wrong).is_err(), "{wrong}");
        }
        assert!(root.tree("up").is_err());
    }
}
