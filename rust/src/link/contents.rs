//! Getting what is in the shared files: from the machines that have it, and from Firestore.

use std::sync::Arc;

use futures_util::stream::{self, StreamExt as _};
use serde_json::json;
use tonic::Status;

use super::Links;
use crate::fleet::entries::Kind;
use crate::fleet::offsite::Offsite;
use crate::fleet::sealed::SealedFiles;
use crate::model::paths::hex;
use crate::model::pool;
use crate::router::server::Router;
use crate::shared::packs::{Brought, Packs, There};
use crate::shared::{self, Stock, Want, hash};
use crate::wire::made::Hash;
use crate::wire::made::fleet_client::FleetClient;
use crate::wire::over::MOST;

/// Files that are fetched at once.
pub(super) const READERS: usize = 8;

impl Links {
    /// Put `wants` into `stock`: how many there were, and the list that Firestore has, where that
    /// was asked.
    pub(super) async fn gets(&self, wants: &[Want], stock: &Arc<Stock>) -> (usize, Option<String>) {
        let found = self.fetched(wants, stock).await;
        if found > 0 {
            return (found, None);
        }
        self.out_of_firestore(wants, stock)
            .await
            .unwrap_or_default()
    }

    /// Lay into `stock` what the other machines have of `wants`; how many that were.
    async fn fetched(&self, wants: &[Want], stock: &Arc<Stock>) -> usize {
        let each = wants.iter().map(|want| self.fetched_one(want, stock));
        let each: Vec<_> = each.collect();
        let all = stream::iter(each).buffer_unordered(READERS);
        all.filter(|found| std::future::ready(*found)).count().await
    }

    async fn fetched_one(&self, want: &Want, stock: &Arc<Stock>) -> bool {
        let mut from = self.up();
        from.sort_by_key(|machine| *machine != want.by);
        for machine in from {
            let Some(content) = self.file_at(&machine, &want.sha).await else {
                continue;
            };
            let stock = Arc::clone(stock);
            let kept = pool::blocking(move || stock.keep(&content)).await;
            match kept {
                Ok(sha) if sha == want.sha => return true,
                Ok(_) => {}
                Err(why) => tracing::warn!(%why, "a shared file could not be kept"),
            }
        }
        false
    }

    /// What `machine` has with the hash `sha`.
    async fn file_at(&self, machine: &str, sha: &str) -> Option<Vec<u8>> {
        let over = self.line_to(machine)?.over()?;
        let mut client = FleetClient::new(over).max_decoding_message_size(MOST);
        let sha256 = bytes_of(sha)?.into();
        let mut told = client.file(Hash { sha256 }).await.ok()?.into_inner();
        let mut content = Vec::new();
        while let Some(part) = told.next().await {
            content.extend_from_slice(&part.ok()?.bytes);
        }
        (hash(&content) == sha).then_some(content)
    }

    /// The same for another machine that asks here.
    pub(super) async fn content(&self, sha: &[u8]) -> Result<Vec<u8>, Status> {
        let stock = self.state().files.stock.clone();
        let none = || Status::not_found("this machine does not have it");
        let (stock, sha) = (stock.ok_or_else(none)?, hex(sha));
        let content = pool::blocking(move || stock.get(&sha)).await;
        content.ok_or_else(none)
    }

    /// What of the fleet's folder only its machines can open.
    pub(super) fn sealed<'a>(&self, offsite: &'a Offsite) -> Option<SealedFiles<'a>> {
        let seal = self.kept()?.held.entries.seal()?;
        Some(SealedFiles { offsite, seal })
    }

    fn packs<'a>(&self, offsite: &'a Offsite) -> Option<Packs<'a>> {
        self.sealed(offsite).map(Packs)
    }

    /// Lay into `stock` what Firestore has of `wants`: how many, and the list that is there, by its
    /// hash. `None`: there is nothing to ask, or no answer.
    async fn out_of_firestore(
        &self,
        wants: &[Want],
        stock: &Arc<Stock>,
    ) -> Option<(usize, Option<String>)> {
        let offsite = self.offsite()?;
        let packs = self.packs(&offsite)?;
        let wanted = wants.iter().map(|want| want.sha.clone()).collect();
        let done = async {
            let (files, there) = packs.there().await?;
            let list = kept_list(there.clone(), stock).await?;
            let found = packs.fetch(&there, &wanted, stock).await?;
            let is_there = wanted.contains(&list);
            let list = (!files.is_empty()).then_some(list);
            Ok::<_, String>((found + usize::from(is_there), list))
        };
        let done: Result<_, String> = done.await;
        done.inspect_err(|why| self.folder_says(Some(why.clone())))
            .ok()
    }

    /// The leader's part: all of it in Firestore, for a fleet that is picked up there.
    pub(super) async fn brings_files(&self, offsite: &Offsite) -> Result<(), String> {
        let named = shared::named(&self.kept_or()?.held.entries);
        let Some(named) = named.filter(|named| self.folder().files.as_ref() != Some(named)) else {
            return Ok(());
        };
        let stock = self.state().files.stock.clone();
        let Some((stock, packs)) = stock.zip(self.packs(offsite)) else {
            return Ok(());
        };
        let mut brought = Brought::More;
        while brought == Brought::More {
            brought = packs.bring(&named, &stock).await?;
        }
        if brought == Brought::All {
            self.folder().files = Some(named);
        }
        Ok(())
    }

    /// Another seal, if there is none that only the machines of the fleet know.
    pub(super) async fn seals_anew(self: &Arc<Self>, router: &Arc<Router>) -> Result<(), String> {
        let Some(seal) = self.kept_or()?.held.entries.next_seal() else {
            return Ok(());
        };
        let seal = vec![(Kind::Seal.alone(), Some(json!(seal)))];
        self.change(router, seal).await.map(|_| ())
    }
}

/// Put the list that is in Firestore into `stock`; its hash.
async fn kept_list(there: There, stock: &Arc<Stock>) -> Result<String, String> {
    let stock = Arc::clone(stock);
    let kept = pool::blocking(move || stock.keep(&there.list.sealed().1)).await;
    kept.map_err(|why| why.to_string())
}

pub(super) fn bytes_of(sha: &str) -> Option<Vec<u8>> {
    let two = |at: usize| u8::from_str_radix(sha.get(at..at + 2)?, 16).ok();
    (0..sha.len()).step_by(2).map(two).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hash_is_read_as_its_bytes() {
        assert_eq!(bytes_of("00ff1a"), Some(vec![0, 255, 26]));
        assert_eq!(bytes_of("0g"), None);
    }
}
