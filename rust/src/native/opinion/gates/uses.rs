//! Where in the project a file is used, by what its files say.

use std::path::Path;

use crate::model::spelling::worded;

/// A file larger than this is not searched for a name.
const FILE_MAX: u64 = 1024 * 1024;
/// As many files are searched, and as many places are shown.
const FILES_MAX: usize = 20_000;
const SHOWN: usize = 5;

/// What a tool puts into a folder that it can fill again, such as that of a build
/// (<https://bford.info/cachedir/>).
const CACHE_TAG: &str = "CACHEDIR.TAG";

/// The files that git would see there, outside what a tool can make again, and that are no larger
/// than what is searched.
pub fn files_in(at: &Path) -> impl Iterator<Item = ignore::DirEntry> {
    let is_kept = |e: &ignore::DirEntry| e.depth() == 0 || !e.path().join(CACHE_TAG).is_file();
    let all = ignore::WalkBuilder::new(at).filter_entry(is_kept).build();
    let all = all.flatten();
    all.take(FILES_MAX).filter(|e| {
        e.metadata()
            .is_ok_and(|m| m.is_file() && m.len() <= FILE_MAX)
    })
}

#[must_use]
pub fn places(count: usize) -> String {
    if count == 1 {
        "1 place".to_owned()
    } else {
        format!("{count} places")
    }
}

/// Where a file is used.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Uses {
    pub count: usize,
    pub first: Vec<String>,
}

impl Uses {
    fn add(&mut self, file: &Path, line: usize) {
        self.count += 1;
        if self.first.len() < SHOWN {
            self.first.push(format!("{}:{line}", worded(file)));
        }
    }
}

/// How a line of code names the file that it uses.
const TAKES: [&str; 9] = [
    "import", "require", "include", "use ", "mod ", "from ", "source ", "load", "export",
];
/// Names that say nothing of a file by themselves.
const GENERIC: [&str; 9] = [
    "main", "index", "mod", "lib", "test", "tests", "types", "utils", "__init__",
];

/// How the lines of others name a file.
struct Names {
    /// With its ending.
    whole: String,
    /// Without, which is a use only in a line that takes something in.
    stem: String,
}

impl Names {
    /// `None` for a file whose name says nothing.
    fn of(path: &Path) -> Option<Self> {
        let word = |part: &std::ffi::OsStr| part.to_string_lossy().into_owned();
        let (whole, stem) = (word(path.file_name()?), word(path.file_stem()?));
        let says = stem.len() >= 3 && !GENERIC.contains(&stem.as_str());
        says.then_some(Self { whole, stem })
    }

    fn are_in(&self, line: &str) -> bool {
        let takes = || TAKES.iter().any(|t| line.contains(t)) && has_word(line, &self.stem);
        has_word(line, &self.whole) || takes()
    }

    /// The numbers of the lines of `text` that name it.
    fn lines(&self, text: &str) -> Vec<usize> {
        if !text.contains(&self.stem) {
            return vec![];
        }
        let lines = text.lines().zip(1..);
        let found = lines.filter(|(line, _)| self.are_in(line));
        found.map(|(_, n)| n).collect()
    }
}

/// The lines of the project's files that name the file at `path`: with its ending, or as what
/// they take in. `skip` are files that are not looked at.
#[must_use]
pub fn references(root: &Path, path: &str, skip: &[&str]) -> Uses {
    let path = Path::new(path);
    let Some(names) = Names::of(path) else {
        return Uses::default();
    };
    let is_other = |at: &Path| at != path && !skip.iter().any(|s| Path::new(s) == at);
    let mut uses = Uses::default();
    for file in files_in(root) {
        let inside = file.path().strip_prefix(root).unwrap_or(path);
        let text = is_other(inside).then(|| std::fs::read_to_string(file.path()).ok());
        for n in names.lines(&text.flatten().unwrap_or_default()) {
            uses.add(inside, n);
        }
    }
    uses
}

fn has_word(line: &str, word: &str) -> bool {
    let edge = |c: char| c.is_alphanumeric() || c == '_';
    line.match_indices(word).any(|(at, found)| {
        let before = line.get(..at).and_then(|t| t.chars().next_back());
        let after = line.get(at + found.len()..).and_then(|t| t.chars().next());
        before.is_none_or(|c| !edge(c)) && after.is_none_or(|c| !edge(c))
    })
}
