//! A file of the project, kept as a pile.

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::Path;

use sha2::{Digest as _, Sha256};

use super::{Piles, named, private};
use crate::session::ids::{ItemId, PileId};

/// A copy on its way, with the sum of what went into it: a file can be larger than the memory.
struct Copy {
    file: File,
    sum: Sha256,
}

impl Write for Copy {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.file.write_all(bytes)?;
        self.sum.update(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

/// Copy `from` to `to`; its name as a pile, and how long it is.
fn copied(from: &Path, to: &Path) -> io::Result<(String, u64)> {
    let mut copy = Copy {
        file: private(to)?,
        sum: Sha256::new(),
    };
    let len = io::copy(&mut File::open(from)?, &mut copy)?;
    Ok((named(&copy.sum.finalize()), len))
}

impl Piles {
    /// Have `pile` of `from` here as well: on one disk it is the same file.
    ///
    /// # Errors
    ///
    /// It is not there, or is not written here.
    pub fn share(&self, from: &Self, pile: &PileId) -> io::Result<()> {
        let (from, to) = (from.known(pile)?, self.known(pile)?);
        if to.is_file() {
            return Ok(());
        }
        fs::create_dir_all(self.folder())?;
        fs::hard_link(&from, &to).or_else(|_| keep_file(self, &from).map(drop))
    }
}

/// Keep what is in the file `from` now, and say how long it is.
///
/// # Errors
///
/// It is not read, or the copy is not written.
pub fn keep_file(piles: &Piles, from: &Path) -> io::Result<(PileId, u64)> {
    fs::create_dir_all(piles.folder())?;
    let staged = piles.folder().join(format!(".{}", ItemId::fresh()));
    let kept = copied(from, &staged).and_then(|(name, len)| {
        fs::rename(&staged, piles.folder().join(&name))?;
        Ok((PileId(name), len))
    });
    kept.inspect_err(|_| drop(fs::remove_file(&staged)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_is_the_pile_that_its_bytes_are_and_one_that_fails_leaves_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let piles = Piles::of(dir.path());
        let bytes = vec![7_u8; 200_000];
        let from = dir.path().join("a.bin");
        fs::write(&from, &bytes).unwrap();
        let (pile, len) = keep_file(&piles, &from).unwrap();
        assert_eq!((pile.clone(), len), (piles.keep(&bytes).unwrap(), 200_000));
        assert_eq!(keep_file(&piles, &from).unwrap().0, pile, "twice is one");
        assert!(keep_file(&piles, &dir.path().join("gone")).is_err());
        let other = Piles::of(&dir.path().join("other"));
        other.share(&piles, &pile).unwrap();
        other.share(&piles, &pile).unwrap();
        assert_eq!(other.read(&pile, 0, 300_000).unwrap(), bytes);
        assert!(other.share(&piles, &"h0".into()).is_err());
        assert_eq!(fs::read_dir(piles.folder()).unwrap().count(), 1);
    }
}
