//! What the first check-in of a folder holds, and what it leaves out: keys, files that are too large
//! for GitHub, what programs make anew, and repositories of their own (`assets/left-out.json`).

use std::path::Path;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

use ignore::gitignore::{Gitignore, GitignoreBuilder};
use ignore::{DirEntry, WalkBuilder};
use serde::{Deserialize, Serialize};

use crate::model::secret;

/// GitHub warns of a larger one.
const LARGE: u64 = 50 << 20;
/// A larger file is no text that somebody wrote a key into.
const LOOKED_AT: u64 = 1 << 20;

#[derive(Debug, Default, Deserialize)]
struct Lists {
    secret: Vec<String>,
    made_anew: Vec<String>,
    /// A file by which a folder says that a program makes it anew.
    says_so_itself: Vec<String>,
}

struct Rules {
    secret: Gitignore,
    made_anew: Gitignore,
    says_so_itself: Vec<String>,
}

fn patterns(lines: &[String]) -> Gitignore {
    let mut all = GitignoreBuilder::new("");
    for line in lines {
        // The lists are ours, and a test reads each line.
        let _ = all.add_line(None, line);
    }
    all.build().unwrap_or_else(|_| Gitignore::empty())
}

static RULES: LazyLock<Rules> = LazyLock::new(|| {
    let lists = include_str!("../../../../assets/left-out.json");
    let lists: Lists = serde_json::from_str(lists).unwrap_or_default();
    Rules {
        secret: patterns(&lists.secret),
        made_anew: patterns(&lists.made_anew),
        says_so_itself: lists.says_so_itself,
    }
});

/// Left out of the first check-in.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct Left {
    /// From the folder on, with `/` between its parts, and one at the end of a folder.
    pub path: String,
    pub why: String,
}

/// What lies in a folder that is not under git.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Holds {
    pub files: u64,
    pub out: Vec<Left>,
}

fn is_folder(entry: &DirEntry) -> bool {
    entry.file_type().is_some_and(|kind| kind.is_dir())
}

fn named(rules: &Gitignore, entry: &DirEntry) -> bool {
    rules
        .matched(entry.file_name(), is_folder(entry))
        .is_ignore()
}

fn has_key(path: &Path) -> bool {
    let bytes = std::fs::read(path).unwrap_or_default();
    std::str::from_utf8(&bytes).is_ok_and(secret::is_in)
}

/// Why a whole folder stays out.
fn against_folder(entry: &DirEntry) -> Option<String> {
    let has = |name: &str| entry.path().join(name).exists();
    if has(".git") {
        return Some("is a repository of its own".to_owned());
    }
    let is_made = named(&RULES.made_anew, entry) || RULES.says_so_itself.iter().any(|one| has(one));
    is_made.then(|| "is made anew by its tools".to_owned())
}

fn against_file(entry: &DirEntry) -> Option<String> {
    let size = entry.metadata().map_or(0, |known| known.len());
    if named(&RULES.made_anew, entry) {
        Some("is made anew by its tools".to_owned())
    } else if named(&RULES.secret, entry) {
        Some("looks like a secret".to_owned())
    } else if size > LARGE {
        Some(format!("is {}", crate::session::block::size(size)))
    } else {
        let has_key = size <= LOOKED_AT && has_key(entry.path());
        has_key.then(|| "holds a key".to_owned())
    }
}

fn against(entry: &DirEntry) -> Option<String> {
    match entry.file_type() {
        Some(kind) if kind.is_dir() => against_folder(entry),
        Some(kind) if kind.is_file() => against_file(entry),
        _ => None,
    }
}

/// `entry` from `folder` on.
fn left(folder: &Path, entry: &DirEntry, why: String) -> Left {
    let path = entry.path().strip_prefix(folder).unwrap_or(entry.path());
    let parts: Vec<_> = path.iter().map(|part| part.to_string_lossy()).collect();
    let end = if is_folder(entry) { "/" } else { "" };
    Left {
        path: parts.join("/") + end,
        why,
    }
}

impl Holds {
    pub(super) fn of(folder: &Path) -> Self {
        let out = Arc::new(Mutex::new(Vec::new()));
        let (found, root) = (Arc::clone(&out), folder.to_owned());
        // A folder that stays out is not walked through.
        let stays = move |entry: &DirEntry| {
            let why = against(entry).filter(|_| entry.depth() > 0);
            let is_in = why.is_none();
            let mut out = found.lock().unwrap_or_else(PoisonError::into_inner);
            out.extend(why.map(|why| left(&root, entry, why)));
            is_in && (entry.depth() == 0 || entry.file_name() != ".git")
        };
        let mut walk = WalkBuilder::new(folder);
        // Its own `.gitignore` counts, also before there is a repository.
        walk.hidden(false).require_git(false).parents(false);
        let walk = walk.filter_entry(stays).build().flatten();
        let files = walk.filter(|entry| !is_folder(entry)).count();
        let mut out = std::mem::take(&mut *out.lock().unwrap_or_else(PoisonError::into_inner));
        out.sort();
        Self {
            files: files as u64,
            out,
        }
    }

    /// The lines of `.gitignore` that leave them out.
    pub(super) fn lines(&self) -> Vec<String> {
        let line = |left: &Left| {
            let mut line = String::from("/");
            for c in left.path.chars() {
                if r"\*?[".contains(c) {
                    line.push('\\');
                }
                line.push(c);
            }
            if line.ends_with(' ') {
                line.insert(line.len() - 1, '\\');
            }
            line
        };
        self.out.iter().map(line).collect()
    }
}
