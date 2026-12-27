//! How large a file may become: 02.8 and 05.11.

use std::path::Path;

use super::{Case, File, Found, Sort, is_made, product};
use crate::native::boot::{matches, project};

const LARGE: Sort = Sort::doubtful("05.11", "large file");
const LONG: Sort = Sort::doubtful("02.8", "long file");
const KIB: usize = 1024;

/// What a project allows, by the names that `gates/staged_check.py` of the kit has for it in
/// `.cdeck/staged_check.toml`.
#[derive(Debug, Clone)]
pub struct Limits {
    /// `max_file_kib`.
    kib: usize,
    /// `big_file_allow`: paths or patterns.
    may_be_large: Vec<String>,
    /// `[file_lines]`: an ending, and how many lines such a file may have.
    lines: Vec<(String, usize)>,
    /// `exclude`: files that somebody else writes.
    may_be_long: Vec<String>,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            kib: KIB,
            may_be_large: vec![],
            lines: vec![],
            may_be_long: vec![],
        }
    }
}

impl Limits {
    /// As many lines are read in one go.
    const LINES: usize = 1600;

    #[must_use]
    pub fn of(root: &Path) -> Self {
        let text = std::fs::read_to_string(root.join(".cdeck/staged_check.toml"));
        text.map_or_else(|_| Self::default(), |text| Self::read(&text))
    }

    fn read(text: &str) -> Self {
        let top = project::table(text, None).unwrap_or_default();
        let value = |name: &str| top.iter().find(|(key, _)| key == name).map(|(_, v)| v);
        let words = |name: &str| value(name).map_or_else(Vec::new, |v| project::words(v));
        let lines = project::table(text, Some("file_lines")).unwrap_or_default();
        let lines = lines.into_iter().filter_map(|(end, cap)| {
            let end = project::text(&end);
            Some((end.trim_matches('"').to_owned(), cap.parse().ok()?))
        });
        let kib = value("max_file_kib").and_then(|v| v.parse().ok());
        Self {
            kib: kib.unwrap_or(Self::default().kib),
            may_be_large: words("big_file_allow"),
            lines: lines.collect(),
            may_be_long: words("exclude"),
        }
    }

    fn lines_of(&self, path: &str) -> usize {
        let own = self.lines.iter().find(|(end, _)| path.ends_with(&**end));
        own.map_or(Self::LINES, |(_, cap)| *cap)
    }
}

fn is_among(patterns: &[String], path: &str) -> bool {
    patterns
        .iter()
        .any(|pattern| pattern == path || matches(pattern, Path::new(path)))
}

/// A file that this change made larger than files may be. One that was so before is not told of at
/// every edit.
pub fn outgrown(case: &Case<'_>) -> Vec<Found> {
    let limits = case.limits;
    let large = case.files.iter().filter(|file| {
        let most = limits.kib * KIB;
        file.bytes.1 > most && file.bytes.0 <= most && !is_among(&limits.may_be_large, file.path)
    });
    let large = large.map(|file| {
        let what = format!(
            "{} KiB, where {} are allowed: git keeps it for ever. Keep it elsewhere, or name it in `big_file_allow` of .cdeck/staged_check.toml",
            file.bytes.1 / KIB, limits.kib
        );
        LARGE.at(file.path, 1, what)
    });
    let long = product(case).filter(|file| is_too_long(file, limits));
    let long = long.map(|file| {
        let what = format!(
            "{} lines, where {} are allowed: split it by what its parts are responsible for",
            file.lines.len(),
            limits.lines_of(file.path)
        );
        LONG.at(file.path, 1, what)
    });
    large.chain(long).collect()
}

fn is_too_long(file: &File<'_>, limits: &Limits) -> bool {
    let most = limits.lines_of(file.path);
    let has_grown = file.lines.len() > most && file.was.len() <= most;
    has_grown && !is_made(file.path) && !is_among(&limits.may_be_long, file.path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_project_sets_its_own_limits() {
        let limits = Limits::read(
            "max_file_kib = 5\nbig_file_allow = [\"assets/*.bin\", \"a.dat\"]\nexclude = [\"docs/old/**\"]\n[file_lines]\n\".ts\" = 1700\n",
        );
        assert_eq!((limits.kib, limits.lines_of("a/b.ts")), (5, 1700));
        assert_eq!(limits.lines_of("a/b.rs"), Limits::LINES);
        assert!(is_among(&limits.may_be_large, "assets/x.bin"));
        assert!(is_among(&limits.may_be_large, "a.dat"));
        assert!(!is_among(&limits.may_be_large, "b.dat"));
        assert!(is_among(&limits.may_be_long, "docs/old/a/b.py"));
        assert_eq!(Limits::read("").kib, 1024);
    }
}
