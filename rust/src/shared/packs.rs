//! The shared files in the owner's Google Drive, for a fleet none of whose machines is on: one list,
//! and what is in the files in packs of some megabytes. One request for each of thousands of files
//! would take hours. Whoever has the fleet's seal opens them.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use super::Stock;
use super::list::List;
use crate::fleet::offsite::Shared;
use crate::fleet::sealed::SealedFiles;
use crate::model::pool;

/// How much goes into a pack, unless one file alone is more.
const FULL: u64 = 8 << 20;
/// After so many the list is written, so that a cut loses no more than these.
const AT_ONCE: usize = 8;

type Done<T> = Result<T, String>;

/// A content, and how many bytes of the pack it is. They lie one behind the other.
type Part = (String, u64);

/// What is there.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct There {
    pub list: List,
    /// By the pack's file.
    packs: BTreeMap<String, Vec<Part>>,
}

fn size(parts: &[Part]) -> u64 {
    parts.iter().map(|(_, size)| size).sum()
}

impl There {
    fn merge(&mut self, other: Self) {
        self.list.merge(other.list);
        self.packs.extend(other.packs);
    }

    /// The contents that the list names, each with its size.
    fn named(&self) -> BTreeMap<String, u64> {
        let all = self.list.0.values();
        all.filter_map(|written| Some((written.sha.clone()?, written.size)))
            .collect()
    }

    /// Take out the packs that are more waste than use.
    fn waste(&mut self) -> BTreeMap<String, Vec<Part>> {
        let named = self.named();
        let is_used = |(sha, _): &&Part| named.contains_key(sha);
        let is_waste = |parts: &[Part]| {
            let used: u64 = parts.iter().filter(is_used).map(|(_, size)| size).sum();
            used * 2 < size(parts) || used == 0
        };
        let (waste, useful) = std::mem::take(&mut self.packs)
            .into_iter()
            .partition(|(_, parts)| is_waste(parts));
        self.packs = useful;
        waste
    }

    /// What no pack has, in groups that each fill one.
    fn missing(&self) -> Vec<Vec<Part>> {
        let packed: BTreeSet<&String> = self.packs.values().flatten().map(|(sha, _)| sha).collect();
        let named = self.named().into_iter();
        let mut groups: Vec<Vec<Part>> = Vec::new();
        for part in named.filter(|(sha, _)| !packed.contains(sha)) {
            match groups.last_mut() {
                Some(group) if size(group) + part.1 <= FULL => group.push(part),
                _ => groups.push(vec![part]),
            }
        }
        groups
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Brought {
    All,
    /// There is more to bring at once.
    More,
    /// This machine does not have the rest yet.
    NotAll,
}

/// The packs in the fleet's part of the folder.
pub struct Packs<'a>(pub SealedFiles<'a>);

impl Packs<'_> {
    /// What is there, and the files that say so: one, but for two leaders who both began it.
    ///
    /// # Errors
    ///
    /// Drive did not give it, or it is not this fleet's.
    pub async fn there(&self) -> Done<(Vec<String>, There)> {
        let files = self.0.named(Shared::List).await?;
        let mut all = There::default();
        for file in &files {
            let Some(read) = self.0.read(file).await? else {
                continue;
            };
            let one = serde_json::from_slice(&read);
            all.merge(one.map_err(|why| format!("the list of files in Google Drive: {why}"))?);
        }
        Ok((files, all))
    }

    /// Bring the list with the hash `named`, and what is missing there of the files in it, as far as
    /// this machine has them.
    ///
    /// # Errors
    ///
    /// Drive did not take it. What it took is not lost.
    pub async fn bring(&self, named: &str, stock: &Arc<Stock>) -> Done<Brought> {
        let (from, sha) = (Arc::clone(stock), named.to_owned());
        let Some(list) = pool::blocking(move || from.list(&sha)).await else {
            return Ok(Brought::NotAll);
        };
        let (files, mut there) = self.there().await?;
        let before = there.clone();
        there.list.merge(list);
        let waste = there.waste();
        let brought = self.pack_the_missing(&mut there, stock).await?;
        let mut gone = Vec::new();
        if brought == Brought::All {
            gone.extend(waste.into_keys());
        } else {
            // It stays until everything in it that is of use lies elsewhere.
            there.packs.extend(waste);
        }
        if there != before || files.len() > 1 {
            self.write(&files, &there).await?;
        }
        self.0.remove(&gone).await?;
        Ok(brought)
    }

    async fn pack_the_missing(&self, there: &mut There, stock: &Arc<Stock>) -> Done<Brought> {
        let missing = there.missing();
        let is_more = missing.len() > AT_ONCE;
        let (mut has_all, mut has_any) = (true, false);
        for group in missing.into_iter().take(AT_ONCE) {
            let wanted = group.len();
            let has = self.pack(group, stock).await?;
            has_all &= has.as_ref().is_some_and(|(_, parts)| parts.len() == wanted);
            has_any |= has.is_some();
            there.packs.extend(has);
        }
        Ok(match (is_more, has_all) {
            (false, true) => Brought::All,
            (true, _) if has_any => Brought::More,
            _ => Brought::NotAll,
        })
    }

    /// Bring one pack with those of `parts` that this machine has.
    async fn pack(
        &self,
        parts: Vec<Part>,
        stock: &Arc<Stock>,
    ) -> Done<Option<(String, Vec<Part>)>> {
        let stock = Arc::clone(stock);
        let (plain, has) = pool::blocking(move || packed(parts, &stock)).await;
        if has.is_empty() {
            return Ok(None);
        }
        let file = self.0.make(Shared::Pack, plain).await?;
        Ok(Some((file, has)))
    }

    async fn write(&self, files: &[String], there: &There) -> Done<()> {
        let plain = serde_json::to_vec(there).map_err(|why| why.to_string())?;
        let Some((first, others)) = files.split_first() else {
            return self.0.make(Shared::List, plain).await.map(|_| ());
        };
        self.0.write(first, plain).await?;
        self.0.remove(others).await
    }

    /// Put those of `wanted` that are there into `stock`; how many.
    ///
    /// # Errors
    ///
    /// Drive did not give a pack, or this machine cannot keep it.
    pub async fn fetch(
        &self,
        there: &There,
        wanted: &BTreeSet<String>,
        stock: &Arc<Stock>,
    ) -> Done<usize> {
        let mut found = 0;
        let is_wanted = |parts: &[Part]| parts.iter().any(|(sha, _)| wanted.contains(sha));
        for (file, parts) in there.packs.iter().filter(|(_, parts)| is_wanted(parts)) {
            let Some(plain) = self.0.read(file).await? else {
                continue;
            };
            let (parts, wanted, stock) = (parts.clone(), wanted.clone(), Arc::clone(stock));
            let kept = pool::blocking(move || unpacked(&plain, &parts, &wanted, &stock)).await;
            found += kept.map_err(|why| why.to_string())?;
        }
        Ok(found)
    }
}

/// Those of `parts` that are in `stock`, one behind the other, and which they are.
fn packed(parts: Vec<Part>, stock: &Stock) -> (Vec<u8>, Vec<Part>) {
    let (mut plain, mut has) = (Vec::new(), Vec::new());
    for (sha, _) in parts {
        if let Some(content) = stock.get(&sha) {
            has.push((sha, content.len() as u64));
            plain.extend(content);
        }
    }
    (plain, has)
}

fn unpacked(
    plain: &[u8],
    parts: &[Part],
    wanted: &BTreeSet<String>,
    stock: &Stock,
) -> std::io::Result<usize> {
    let (mut rest, mut found) = (plain, 0);
    for (sha, size) in parts {
        let size = usize::try_from(*size).unwrap_or(usize::MAX);
        let (content, after) = rest.split_at(size.min(rest.len()));
        rest = after;
        if wanted.contains(sha) {
            found += usize::from(stock.keep(content)? == *sha);
        }
    }
    Ok(found)
}

#[cfg(test)]
#[path = "packs_tests.rs"]
mod tests;
