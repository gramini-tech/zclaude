//! A folder that cdeck writes whole: a new version of it takes the place of the old one at once, or
//! not at all.

use std::path::{Path, PathBuf};

/// Which version is there.
pub const VERSION: &str = ".version";

pub struct Whole<'a> {
    pub dir: &'a Path,
    pub version: &'a str,
    /// What was made in it since, that goes along to the next version.
    pub keeps: Option<&'a str>,
}

impl Whole<'_> {
    #[must_use]
    pub fn is_current(&self) -> bool {
        std::fs::read_to_string(self.dir.join(VERSION)).is_ok_and(|v| v == self.version)
    }

    fn beside(&self, what: &str) -> PathBuf {
        let mut name = self.dir.file_name().unwrap_or_default().to_owned();
        name.push(format!(".{what}-{}", std::process::id()));
        self.dir.with_file_name(name)
    }

    /// Have `fill` make a new folder, unless this version is there. Blocking.
    ///
    /// # Errors
    ///
    /// What stood in the way; the folder is then as it was.
    pub fn put(&self, fill: impl FnOnce(&Path) -> Result<(), String>) -> Result<(), String> {
        if self.is_current() {
            return Ok(());
        }
        let (new, old) = (self.beside("new"), self.beside("old"));
        let made = std::fs::create_dir_all(&new)
            .map_err(|error| self.failed(&error))
            .and_then(|()| fill(&new));
        let done = made.and_then(|()| {
            let swapped = self.swap(&new, &old);
            swapped.map_err(|error| self.failed(&error))
        });
        if done.is_err() && !self.dir.exists() {
            // As it was before.
            let _ = std::fs::rename(&old, self.dir);
        }
        for gone in [&new, &old] {
            let _ = std::fs::remove_dir_all(gone);
        }
        // Another cdeck may have been first.
        done.or_else(|error| self.is_current().then_some(()).ok_or(error))
    }

    fn swap(&self, new: &Path, old: &Path) -> std::io::Result<()> {
        std::fs::write(new.join(VERSION), self.version)?;
        if self.dir.exists() {
            std::fs::rename(self.dir, old)?;
        }
        let kept = self.keeps.map(|what| (old.join(what), new.join(what)));
        let fits = |(was, place): &(PathBuf, PathBuf)| {
            was.exists() && place.parent().is_some_and(Path::exists)
        };
        if let Some((was, place)) = kept.filter(fits) {
            std::fs::rename(was, place)?;
        }
        std::fs::rename(new, self.dir)
    }

    fn failed(&self, error: &std::io::Error) -> String {
        format!("{}: {error}", self.dir.display())
    }
}
