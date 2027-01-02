//! The chat in the owner's account at Google, for a fleet none of whose machines is on: the lines of the
//! books in files of up to 4 MB, each picture and file, and for every month a list of what is where.
//! All of it is sealed to the fleet's machines.

mod books;
mod index;
mod pages;
mod piles;
#[cfg(test)]
mod tests;

use std::collections::BTreeSet;
use std::io;

use futures_util::stream::{self, StreamExt as _, TryStreamExt as _};
use futures_util::try_join;

pub use index::Index;
use index::Volume;

use crate::fleet::offsite::Shared;
use crate::fleet::sealed::SealedFiles;

/// Lists that are read at once.
const READERS: usize = 8;
/// After so many files the lists are written, so that a cut loses no more than these.
const AT_ONCE: usize = 8;
/// A file that no list names for so long was made before a cut. A younger one may be another
/// leader's, whose list is still to come.
const LEFT_MS: i64 = 24 * 60 * 60 * 1000;

type Done<T> = Result<T, String>;

fn said(error: &io::Error) -> String {
    format!("this machine's copy of the inbox: {error}")
}

/// What is there of the chat.
pub struct Talk<'a>(pub SealedFiles<'a>);

impl Talk<'_> {
    /// Which file holds what.
    ///
    /// # Errors
    ///
    /// Google did not give it, or it is not this fleet's.
    pub async fn index(&self) -> Done<Index> {
        let (volumes, files) = try_join!(self.0.named(Shared::TALK), self.0.named(Shared::TOLD))?;
        let each: Vec<_> = volumes.into_iter().map(|file| self.volume(file)).collect();
        let read = stream::iter(each).buffered(READERS);
        let read: Vec<Option<Volume>> = read.try_collect().await?;
        let mut index = Index::default();
        for volume in read.into_iter().flatten() {
            index.takes(volume);
        }
        self.compares(&mut index, files.into_iter().collect())
            .await?;
        Ok(index)
    }

    async fn volume(&self, file: String) -> Done<Option<Volume>> {
        let Some(read) = self.0.read(&file).await? else {
            return Ok(None);
        };
        let volume = serde_json::from_slice(&read);
        let mut volume: Volume =
            volume.map_err(|why| format!("a list of the inbox at Google: {why}"))?;
        volume.file = Some(file);
        Ok(Some(volume))
    }

    /// Take what is not `there` out of `index`, and what it does not name out of the copy at Google.
    async fn compares(&self, index: &mut Index, there: BTreeSet<String>) -> Done<()> {
        let named = index.files();
        for file in named.difference(&there) {
            // A list of many files can be some seconds old.
            if self.0.age_ms(file).await?.is_none() {
                index.loses(file);
            }
        }
        for file in there.difference(&named) {
            let age = self.0.age_ms(file).await?;
            let is_left = age.is_some_and(|age| age > LEFT_MS);
            index.out.extend(is_left.then(|| file.clone()));
        }
        Ok(())
    }

    pub(in crate::inbox::offsite) async fn settles_some(&self, index: &mut Index) -> Done<()> {
        if index.made < AT_ONCE {
            return Ok(());
        }
        self.settles(index).await
    }

    /// Write the lists that changed, and then take away what none of them names any more.
    ///
    /// # Errors
    ///
    /// Google did not take it. `index` has to be read anew then.
    pub async fn settles(&self, index: &mut Index) -> Done<()> {
        let changed = std::mem::take(&mut index.changed);
        for month in &changed {
            if let Some(volume) = index.volumes.get_mut(month) {
                self.writes(volume).await?;
            }
        }
        index.volumes.retain(|_, volume| !volume.is_empty());
        index.made = 0;
        self.0.remove(&std::mem::take(&mut index.out)).await
    }

    async fn writes(&self, volume: &mut Volume) -> Done<()> {
        if volume.is_empty() {
            return self.0.remove(volume.file.as_slice()).await;
        }
        let plain = serde_json::to_vec(volume).map_err(|why| why.to_string())?;
        if let Some(file) = &volume.file {
            return self.0.write(file, plain).await;
        }
        volume.file = Some(self.0.make(Shared::TALK, plain).await?);
        Ok(())
    }
}
