//! What is in the shared files, by its hash: from the files themselves, and from
//! `~/.cdeck/fleet/files/`, which has the lists, what both sides had last of a file that can be put
//! together, and what was fetched and is not in its place yet.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::PathBuf;

use super::list::{List, hash};
use super::place::Place;
use super::scan::Local;
use crate::model::store::write_private;

pub struct Stock {
    at: PathBuf,
    pub place: Place,
    /// The files here by what is in them.
    names: BTreeMap<String, String>,
}

/// A name that another machine gave is a hash before it is a path.
fn is_a_hash(sha: &str) -> bool {
    sha.len() == 64 && sha.bytes().all(|c| c.is_ascii_hexdigit())
}

impl Stock {
    #[must_use]
    pub fn new(at: PathBuf, place: Place, files: &BTreeMap<String, Local>) -> Self {
        let names = files.iter();
        let names = names.map(|(name, local)| (local.sha.clone(), name.clone()));
        let names = names.collect();
        Self { at, place, names }
    }

    /// What has the hash `sha`; `None` where this machine does not have it.
    #[must_use]
    pub fn get(&self, sha: &str) -> Option<Vec<u8>> {
        let is_it = |bytes: &Vec<u8>| hash(bytes) == sha;
        let kept = is_a_hash(sha).then(|| fs::read(self.at.join(sha)).ok())?;
        kept.filter(is_it).or_else(|| {
            let name = self.names.get(sha)?;
            self.place.content(name).ok()?.filter(is_it)
        })
    }

    /// The list of files with the hash `sha`, if this machine has it.
    #[must_use]
    pub fn list(&self, sha: &str) -> Option<List> {
        let text = self.get(sha)?;
        let read = serde_json::from_slice(&text);
        read.inspect_err(|why| tracing::warn!(%why, "a list of shared files is not read"))
            .ok()
    }

    /// # Errors
    ///
    /// It is not written.
    pub fn keep(&self, bytes: &[u8]) -> io::Result<String> {
        let sha = hash(bytes);
        let file = self.at.join(&sha);
        if !file.exists() {
            write_private(&file, bytes)?;
        }
        Ok(sha)
    }

    /// Forget all but `these`.
    pub fn keep_only(&self, these: &BTreeSet<String>) {
        for entry in fs::read_dir(&self.at).into_iter().flatten().flatten() {
            let name = entry.file_name();
            let is_over = name
                .to_str()
                .is_some_and(|n| is_a_hash(n) && !these.contains(n));
            if is_over && let Err(why) = fs::remove_file(entry.path()) {
                tracing::warn!(%why, "a content that nobody names stays");
            }
        }
    }
}
