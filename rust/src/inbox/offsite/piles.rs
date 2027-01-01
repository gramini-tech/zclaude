//! The pictures and files, there and back.

use std::fs::OpenOptions;
use std::io::{self, Write as _};
use std::path::Path;

use super::{Done, Index, Talk, said};
use crate::fleet::offsite::Shared;
use crate::fleet::sealed::FULL;
use crate::inbox::books::month;
use crate::model::pool;
use crate::model::time::now_ms;
use crate::session::ids::{ItemId, PileId};
use crate::session::pile::{Piles, keep_file};

/// How much of a file is read for one there.
const PART: usize = 4 << 20;
const _: () = assert!(PART as u64 == FULL);

fn lengthens(at: &Path, part: &[u8]) -> io::Result<()> {
    at.parent().map_or(Ok(()), std::fs::create_dir_all)?;
    let mut file = OpenOptions::new();
    file.create(true).append(true).open(at)?.write_all(part)
}

impl Talk<'_> {
    /// Bring one of `piles`, in as many files as it fills.
    ///
    /// # Errors
    ///
    /// Firestore did not take it, or it is not here.
    pub async fn bring_pile(&self, index: &mut Index, piles: &Piles, pile: PileId) -> Done<()> {
        let mut files = Vec::new();
        let mut at = 0;
        loop {
            let (from, of) = (piles.clone(), pile.clone());
            let part = pool::blocking(move || from.read(&of, at, PART)).await;
            let part = part.map_err(|error| said(&error))?;
            let len = part.len() as u64;
            files.push(self.0.make(Shared::TOLD, part).await?);
            at += len;
            if len < FULL {
                break;
            }
        }
        index.puts_pile(month(now_ms().unsigned_abs()), pile, files);
        self.settles_some(index).await
    }

    /// Get `pile` into `piles`; whether it is there.
    ///
    /// # Errors
    ///
    /// Firestore did not give it, or the disk did not take it.
    pub async fn fetch(&self, index: &Index, pile: &PileId, piles: &Piles) -> Done<bool> {
        let Some(files) = index.pile(pile) else {
            return Ok(false);
        };
        let staged = piles.folder().join(format!(".{}", ItemId::fresh()));
        let lies = self.lies_in(files, &staged).await;
        let (to, from) = (piles.clone(), staged);
        let kept = pool::blocking(move || {
            let kept = lies.and_then(|()| keep_file(&to, &from).map_err(|error| said(&error)));
            // It may not have been begun.
            let _ = std::fs::remove_file(&from);
            kept
        });
        Ok(kept.await?.0 == *pile)
    }

    /// Put what is in `files` into the file `at`, one behind the other.
    async fn lies_in(&self, files: &[String], at: &Path) -> Done<()> {
        for file in files {
            let part = self.0.read(file).await?;
            let part = part.ok_or("a file of the inbox is not in Firestore any more")?;
            let at = at.to_owned();
            let written = pool::blocking(move || lengthens(&at, &part)).await;
            written.map_err(|error| said(&error))?;
        }
        Ok(())
    }
}
