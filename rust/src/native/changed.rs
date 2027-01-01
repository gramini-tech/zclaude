//! What git reports of a folder: which files differ from the last commit, and how.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use serde::Serialize;

use super::undo::git;

/// How a file differs from the last commit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Git {
    #[serde(rename = "M")]
    Changed,
    #[serde(rename = "A")]
    Added,
    #[serde(rename = "D")]
    Deleted,
    /// Git does not know it yet.
    #[serde(rename = "?")]
    New,
}

impl Git {
    /// `xy`: the two letters of `git status`, for what is staged and for the folder.
    fn of(xy: &str) -> Self {
        if xy.contains('D') {
            Self::Deleted
        } else if xy.starts_with('A') {
            Self::Added
        } else {
            Self::Changed
        }
    }
}

/// The state of a repository against its last commit.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Against {
    /// The commit, or `(initial)`.
    pub head: String,
    /// By path from the repository's top folder.
    pub files: BTreeMap<String, Git>,
}

impl Against {
    /// What git says of `folder` and all below it. `None`: it is in no repository, or git took
    /// longer than `limit`.
    #[must_use]
    pub fn read(folder: &Path, limit: Duration) -> Option<Self> {
        let args = [
            "status",
            "--porcelain=v2",
            "--branch",
            "-z",
            "-uall",
            "--no-renames",
            "--",
            ".",
        ];
        let status = git(folder, &args, limit)?;
        Some(Self::of(&String::from_utf8_lossy(&status)))
    }

    fn of(status: &str) -> Self {
        let lines = || status.split('\0').filter_map(|line| line.split_once(' '));
        let mut facts = lines().filter(|(kind, _)| *kind == "#");
        let head = facts.find_map(|(_, rest)| rest.strip_prefix("branch.oid "));
        let mut files: BTreeMap<String, Git> = lines()
            .filter_map(|(kind, rest)| tracked(rest, fields(kind)?))
            .collect();
        for (_, path) in lines().filter(|(kind, _)| *kind == "?") {
            // One that was taken out of the next commit and is there is another one now.
            let known = files.entry(path.to_owned());
            known
                .and_modify(|git| *git = Git::Changed)
                .or_insert(Git::New);
        }
        let head = head.unwrap_or_default().to_owned();
        Self { head, files }
    }
}

/// How many fields stand before the path of a file that git knows.
fn fields(kind: &str) -> Option<usize> {
    match kind {
        "1" => Some(7),
        "u" => Some(9),
        _ => None,
    }
}

/// A file that git knows, with `fields` fields before its path. A repository in it is none of its
/// files.
fn tracked(rest: &str, fields: usize) -> Option<(String, Git)> {
    let mut words = rest.splitn(fields + 1, ' ');
    let (xy, sub) = (words.next()?, words.next()?);
    let path = words.last()?;
    (!sub.starts_with('S')).then(|| (path.to_owned(), Git::of(xy)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_git_says_is_read_with_spaces_in_names_and_without_repositories_in_it() {
        let line = |xy: &str, sub: &str, path: &str| format!("1 {xy} {sub} 1 2 3 4 5 {path}");
        let status = [
            "# branch.oid abc".to_owned(),
            "# branch.head main".to_owned(),
            line(".M", "N...", "two words.rs"),
            line("A.", "N...", "new.rs"),
            line(".D", "N...", "gone.rs"),
            line("D.", "N...", "again.rs"),
            line(".M", "S.M.", "inner"),
            "u UU N... 1 2 3 4 5 6 7 both.rs".to_owned(),
            "? again.rs".to_owned(),
            "? draft ü.md".to_owned(),
        ];
        let all = Against::of(&status.join("\0"));
        assert_eq!(all.head, "abc");
        let files = [
            ("again.rs", Git::Changed),
            ("both.rs", Git::Changed),
            ("draft ü.md", Git::New),
            ("gone.rs", Git::Deleted),
            ("new.rs", Git::Added),
            ("two words.rs", Git::Changed),
        ];
        let files = files.map(|(path, git)| (path.to_owned(), git));
        assert_eq!(all.files, files.into());
    }
}
