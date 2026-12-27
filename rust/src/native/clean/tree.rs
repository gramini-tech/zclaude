//! What git knows of a change: the texts before and after, and how often a name stands in the tree.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;
use std::time::Duration;

use super::Change;
use crate::native::undo::git;

const LIMIT: Duration = Duration::from_secs(20);
/// What every history begins with.
const NOTHING: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";
/// A name is looked for among others up to so many: a command line has an end.
const NAMES: usize = 400;

/// The id of the commit that git calls so.
fn commit(root: &Path, name: &str) -> Option<String> {
    let name = format!("{name}^{{commit}}");
    let args = ["rev-parse", "--verify", "-q", "--end-of-options", &name];
    let id = String::from_utf8(git(root, &args, LIMIT)?).ok()?;
    Some(id.trim().to_owned())
}

/// Which change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Of {
    /// What the folder holds and the last commit does not.
    Now,
    /// What the next commit takes in.
    Staged,
    /// From one commit to another.
    Between(String, String),
}

impl Of {
    /// One commit, or `<from>..<to>`. `None` when git does not know it.
    #[must_use]
    pub fn named(root: &Path, name: &str) -> Option<Self> {
        if let Some((from, to)) = name.split_once("..") {
            return Some(Self::Between(commit(root, from)?, commit(root, to)?));
        }
        let to = commit(root, name)?;
        let from = commit(root, &format!("{to}^1")).unwrap_or_else(|| NOTHING.to_owned());
        Some(Self::Between(from, to))
    }

    /// A file on one side of it.
    fn bytes(&self, root: &Path, path: &str, is_after: bool) -> Option<Vec<u8>> {
        let at = match (self, is_after) {
            (Self::Now, true) => return std::fs::read(root.join(path)).ok(),
            (Self::Staged, true) => format!(":{path}"),
            (Self::Now | Self::Staged, false) => format!("HEAD:{path}"),
            (Self::Between(from, _), false) => format!("{from}:{path}"),
            (Self::Between(_, to), true) => format!("{to}:{path}"),
        };
        git(root, &["cat-file", "blob", &at], LIMIT)
    }

    fn listed(&self, root: &Path) -> Option<Vec<(String, Option<String>)>> {
        let mut args = vec![
            "diff",
            "--name-status",
            "-z",
            "-M",
            "--diff-filter=AMR",
            "--no-ext-diff",
        ];
        match self {
            Self::Now => args.push("HEAD"),
            Self::Staged => args.push("--cached"),
            Self::Between(from, to) => args.extend([from.as_str(), to.as_str()]),
        }
        let listed = git(root, &args, LIMIT)?;
        let mut words = listed
            .split(|b| *b == 0)
            .map(|w| String::from_utf8_lossy(w).into_owned());
        let mut found = vec![];
        while let Some(state) = words.next().filter(|s| !s.is_empty()) {
            let path = words.next()?;
            found.push(match state.chars().next()? {
                'A' => (path, None),
                'R' => (words.next()?, Some(path)),
                _ => (path.clone(), Some(path)),
            });
        }
        if *self == Self::Now {
            let new = git(root, &["ls-files", "-o", "--exclude-standard", "-z"], LIMIT)?;
            let new = new.split(|b| *b == 0).filter(|w| !w.is_empty());
            found.extend(new.map(|w| (String::from_utf8_lossy(w).into_owned(), None)));
        }
        Some(found)
    }

    /// Each file that is new or other than before; what is no text has only its size.
    #[must_use]
    pub fn changes(&self, root: &Path) -> Option<Vec<Change>> {
        let listed = self.listed(root)?.into_iter();
        let changes = listed.filter_map(|(path, was)| {
            let after = self.bytes(root, &path, true)?;
            let before = was.map(|was| self.bytes(root, &was, false).unwrap_or_default());
            Some(Change {
                path,
                bytes: (before.as_ref().map_or(0, Vec::len), after.len()),
                before: before.map(text),
                after: text(after),
            })
        });
        Some(changes.collect())
    }

    /// How often each name stands in the whole tree after the change. One that git did not find, or
    /// could not look for, is left out.
    #[must_use]
    pub fn uses(&self, root: &Path, names: &BTreeSet<&str>) -> BTreeMap<String, usize> {
        let mut args = vec!["grep", "-h", "-o", "-w", "-F", "-I"];
        match self {
            Self::Now => args.push("--untracked"),
            Self::Staged => args.push("--cached"),
            Self::Between(..) => {}
        }
        args.extend(names.iter().take(NAMES).flat_map(|name| ["-e", name]));
        if let Self::Between(_, to) = self {
            args.push(to);
        }
        // From the top, wherever `root` is.
        args.extend(["--", ":/"]);
        let found = git(root, &args, LIMIT).unwrap_or_default();
        let mut uses: BTreeMap<String, usize> = BTreeMap::new();
        for name in String::from_utf8_lossy(&found).lines() {
            *uses.entry(name.to_owned()).or_default() += 1;
        }
        // Those that were not looked for are not called unused.
        for name in names.iter().skip(NAMES) {
            uses.insert((*name).to_owned(), usize::MAX);
        }
        uses
    }
}

fn text(bytes: Vec<u8>) -> String {
    String::from_utf8(bytes).unwrap_or_default()
}

/// Lines that a change takes away: what stands elsewhere in the same change was moved.
pub(super) struct Gone<'a>(HashMap<&'a str, usize>);

impl<'a> Gone<'a> {
    pub(super) fn of(lines: impl Iterator<Item = &'a str>) -> Self {
        let mut gone = HashMap::new();
        for line in lines.map(str::trim).filter(|line| !line.is_empty()) {
            *gone.entry(line).or_default() += 1;
        }
        Self(gone)
    }

    /// Whether a new line is one of those that went, each once.
    pub(super) fn takes(&mut self, line: &str) -> bool {
        self.0.get_mut(line.trim()).is_some_and(|left| {
            let had = *left > 0;
            *left = left.saturating_sub(1);
            had
        })
    }
}
