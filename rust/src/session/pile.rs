//! Bytes with a name, in a session's `piles/` folder. An event says a pile's name and never its
//! bytes, so a gigabyte of output costs the log a few characters and no process carries it.
//!
//! A pile whose content is known whole is named by its hash and written once. One that grows (a
//! command's output) is named by its number, and the command writes the file itself: it is its
//! standard output.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use super::ids::PileId;

mod copied;

pub use copied::keep_file;

/// Content longer than this is a pile, and a range of one is read in pieces of it.
pub const INLINE_MAX: usize = 16 * 1024;

/// The highest number that was given, once an output was removed.
const LAST: &str = ".last";

/// The piles of one session.
#[derive(Debug, Clone)]
pub struct Piles {
    dir: PathBuf,
}

impl Piles {
    /// Of the session whose folder is `session`.
    #[must_use]
    pub fn of(session: &Path) -> Self {
        Self {
            dir: session.join("piles"),
        }
    }

    /// The folder of the session that they belong to.
    #[must_use]
    pub fn session(&self) -> Option<&Path> {
        self.dir.parent()
    }

    /// Where they are kept.
    #[must_use]
    pub fn folder(&self) -> &Path {
        &self.dir
    }

    /// The file a pile is kept in; `None` for a name that could leave the folder.
    #[must_use]
    pub fn path(&self, pile: &PileId) -> Option<PathBuf> {
        pile.is_safe().then(|| self.dir.join(&pile.0))
    }

    /// Keep `bytes`, named by what they are: the same content twice is one pile.
    pub fn keep(&self, bytes: &[u8]) -> io::Result<PileId> {
        let name = named(&Sha256::digest(bytes));
        let path = self.dir.join(&name);
        if !path.exists() {
            fs::create_dir_all(&self.dir)?;
            let staged = self.dir.join(format!(".{name}.{}", std::process::id()));
            private(&staged)?.write_all(bytes)?;
            fs::rename(&staged, &path)?;
        }
        Ok(PileId(name))
    }

    /// A new pile that something will write into, and the file to give it.
    pub fn grow(&self) -> io::Result<(PileId, File)> {
        fs::create_dir_all(&self.dir)?;
        let last = fs::read_to_string(self.dir.join(LAST))
            .ok()
            .and_then(|text| text.trim().parse().ok());
        let there = self.numbers()?.into_iter().map(|(number, _)| number).max();
        let mut next = there.max(last).unwrap_or(0) + 1;
        loop {
            match private(&self.dir.join(next.to_string())) {
                Ok(file) => return Ok((PileId(next.to_string()), file)),
                // A child shares its parent's folder and may have taken the number just now.
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => next += 1,
                Err(error) => return Err(error),
            }
        }
    }

    /// The outputs there are, by number.
    fn numbers(&self) -> io::Result<Vec<(u64, PathBuf)>> {
        let all = match fs::read_dir(&self.dir) {
            Ok(all) => all,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error),
        };
        let numbered = all.flatten().filter_map(|entry| {
            let number = super::retain::number(&entry.file_name())?;
            Some((number, entry.path()))
        });
        Ok(numbered.collect())
    }

    /// Remove the outputs that are `old`; how many went. The log goes on naming them, so their
    /// numbers are never given again.
    pub fn forget_outputs(&self, old: impl Fn(&Path) -> bool) -> io::Result<usize> {
        let all = self.numbers()?;
        let gone: Vec<&PathBuf> = all
            .iter()
            .filter_map(|(_, path)| old(path).then_some(path))
            .collect();
        if gone.is_empty() {
            return Ok(0);
        }
        let known = fs::read_to_string(self.dir.join(LAST)).ok();
        let known = known.and_then(|text| text.trim().parse::<u64>().ok());
        let last = all.iter().map(|(number, _)| *number).max().max(known);
        fs::write(self.dir.join(LAST), last.unwrap_or(0).to_string())?;
        for path in &gone {
            fs::remove_file(path)?;
        }
        Ok(gone.len())
    }

    pub fn len(&self, pile: &PileId) -> io::Result<u64> {
        Ok(fs::metadata(self.known(pile)?)?.len())
    }

    /// At most `max` bytes from `from`; fewer at the end, none past it.
    pub fn read(&self, pile: &PileId, from: u64, max: usize) -> io::Result<Vec<u8>> {
        let mut file = File::open(self.known(pile)?)?;
        file.seek(SeekFrom::Start(from))?;
        let mut bytes = Vec::new();
        file.take(max as u64).read_to_end(&mut bytes)?;
        Ok(bytes)
    }

    /// All of a pile that is known to be small, such as a prompt.
    pub fn text(&self, pile: &PileId) -> io::Result<String> {
        fs::read_to_string(self.known(pile)?)
    }

    fn known(&self, pile: &PileId) -> io::Result<PathBuf> {
        self.path(pile)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "not a pile's name"))
    }
}

/// Hash names start with a letter, numbers do not, so the two can never meet.
fn named(digest: &[u8]) -> String {
    let start = digest.get(..16).unwrap_or_default();
    format!("h{}", crate::model::paths::hex(start))
}

/// A new file only its owner can read.
fn private(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    options.open(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_same_bytes_are_one_pile_and_growing_ones_are_numbered() {
        let dir = tempfile::tempdir().unwrap();
        let piles = Piles::of(dir.path());
        let a = piles.keep(b"same").unwrap();
        assert_eq!(piles.keep(b"same").unwrap(), a);
        assert_ne!(piles.keep(b"other").unwrap(), a);
        let (one, mut file) = piles.grow().unwrap();
        let (two, _) = piles.grow().unwrap();
        assert_eq!((one.as_str(), two.as_str()), ("1", "2"));
        file.write_all(b"0123456789").unwrap();
        assert_eq!(
            piles.read(&one, 4, 3).unwrap(),
            b"456",
            "read while it grows"
        );
        assert_eq!(piles.read(&one, 99, 3).unwrap(), b"");
        assert_eq!(piles.len(&one).unwrap(), 10);
    }

    #[test]
    fn a_name_cannot_leave_the_folder() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("log.jsonl"), "secret").unwrap();
        let piles = Piles::of(dir.path());
        for name in ["../log.jsonl", "/etc/passwd", "", ".."] {
            assert!(piles.read(&name.into(), 0, 9).is_err(), "{name}");
        }
    }
}
