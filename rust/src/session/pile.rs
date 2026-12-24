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

/// Content longer than this is a pile, and a range of one is read in pieces of it.
pub const INLINE_MAX: usize = 16 * 1024;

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

    /// The file a pile is kept in; `None` for a name that could leave the folder.
    #[must_use]
    pub fn path(&self, pile: &PileId) -> Option<PathBuf> {
        pile.is_safe().then(|| self.dir.join(&pile.0))
    }

    /// Keep `bytes`, named by what they are: the same content twice is one pile.
    pub fn keep(&self, bytes: &[u8]) -> io::Result<PileId> {
        let digest = Sha256::digest(bytes);
        // Hash names start with a letter, numbers do not, so the two can never meet.
        let name = format!(
            "h{}",
            crate::model::paths::hex(digest.get(..16).unwrap_or_default())
        );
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
        let mut next = fs::read_dir(&self.dir)?
            .flatten()
            .filter_map(|e| e.file_name().to_str()?.parse::<u64>().ok())
            .max()
            .unwrap_or(0)
            + 1;
        loop {
            match private(&self.dir.join(next.to_string())) {
                Ok(file) => return Ok((PileId(next.to_string()), file)),
                // A child shares its parent's folder and may have taken the number just now.
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => next += 1,
                Err(error) => return Err(error),
            }
        }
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
