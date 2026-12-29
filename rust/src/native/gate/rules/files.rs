//! The files that a rule names, in the way of `.gitignore`, and what those that nobody is to read
//! mean for a search and for a command that prints them.

use std::path::{Path, PathBuf};

use ignore::gitignore::{Gitignore, GitignoreBuilder};

use super::{Rule, Rules, bare};
use crate::native::command::{parts, shown_by};
use crate::native::gate::act::{Act, Kind, real};

/// The files that the rules keep from being read.
#[derive(Debug, Default)]
pub struct Unread(Vec<Gitignore>);

impl Unread {
    /// Whether `path`, with links resolved, is one of them.
    #[must_use]
    pub fn has(&self, path: &Path) -> bool {
        self.0.iter().any(|files| is_among(files, path))
    }
}

impl Rules {
    /// What nobody here reads, for a search that comes by it. `near`: where it begins.
    #[must_use]
    pub fn unread(&self, near: &Path) -> Unread {
        let rules = self.deny.iter().filter(|rule| rule.is_about("Read"));
        let named = rules.filter_map(|rule| rule.named(near, &self.cwd));
        Unread(named.collect())
    }
}

impl Rule {
    /// Whether `act` is a command that prints a file of a rule on reading.
    pub(super) fn is_shown_by(&self, act: &Act, cwd: &Path) -> bool {
        let Kind::Run { command, .. } = &act.kind else {
            return false;
        };
        self.is_about("Read") && {
            let parts = parts(command);
            let names = parts.iter().flat_map(|part| shown_by(bare(part)));
            let mut paths = names.map(|name| real(&cwd.join(name)));
            paths.any(|path| self.covers(&path, cwd))
        }
    }

    /// Whether its pattern covers a path.
    pub(super) fn covers(&self, path: &Path, cwd: &Path) -> bool {
        let files = self.named(path, cwd);
        files.is_some_and(|files| is_among(&files, path))
    }

    /// The files of its pattern. `near`: one of them, or a folder with some, which says the drive.
    fn named(&self, near: &Path, cwd: &Path) -> Option<Gitignore> {
        let spec = self.spec.as_deref()?;
        let home = std::env::home_dir().unwrap_or_default();
        let (base, pattern) = if let Some(rest) = spec.strip_prefix("//") {
            let (base, rest) = from_the_top(rest, near);
            (base, format!("/{rest}"))
        } else if let Some(rest) = spec.strip_prefix("~/") {
            (home, format!("/{rest}"))
        } else if spec.starts_with('/') {
            (self.base.clone(), spec.to_owned())
        } else {
            let spec = spec.strip_prefix("./").unwrap_or(spec);
            (cwd.to_owned(), spec.to_owned())
        };
        let base = crate::model::spelling::real(&base).unwrap_or(base);
        let mut builder = GitignoreBuilder::new(&base);
        builder.add_line(None, &pattern).ok()?;
        builder.build().ok()
    }
}

fn is_among(files: &Gitignore, path: &Path) -> bool {
    path.starts_with(files.path()) && files.matched_path_or_any_parents(path, false).is_ignore()
}

/// Where a `//` pattern begins, and what is left of it. On Windows it names the drive first, as
/// Claude Code reads it (`//c/Users/**`), or means the drive that the file is on.
fn from_the_top<'a>(rest: &'a str, path: &Path) -> (PathBuf, &'a str) {
    if cfg!(windows) {
        let (drive, below) = rest.split_once('/').unwrap_or((rest, ""));
        if drive.len() == 1 && drive.starts_with(|c: char| c.is_ascii_alphabetic()) {
            return (format!("{}:\\", drive.to_ascii_uppercase()).into(), below);
        }
    }
    let top = path.ancestors().last().unwrap_or(path);
    (top.to_owned(), rest)
}
