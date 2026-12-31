//! The files that the machines share, kept the same: what was edited here goes into the list, and
//! what another machine changed is fetched from it, or from Google Drive where none has it.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::sync::watch;
use tokio::time::{Instant, sleep, timeout};

use super::Links;
use super::share::Kept;
use crate::model::pool;
use crate::router::server::Router;
use crate::shared::{self, Beside, Named, Settled, Stock, Want};

/// How often it is looked whether something was edited that the system did not tell of.
const LOOK: Duration = Duration::from_mins(10);
/// How long the list that the store names is waited for.
const MISSED: Duration = Duration::from_mins(1);
/// How much is fetched before it is put in its place.
const BATCH: u64 = 64 << 20;

/// How it stands with them.
#[derive(Default)]
pub(super) struct Files {
    pub(super) stock: Option<Arc<Stock>>,
    /// What is to be fetched yet, and how much that is.
    wants: usize,
    bytes: u64,
    hindered: Vec<String>,
    beside: Vec<Beside>,
}

impl Files {
    /// For the people at a deck.
    pub(super) fn said(&self) -> Value {
        json!({ "wants": self.wants, "bytes": self.bytes, "hindered": self.hindered,
            "beside": self.beside })
    }
}

/// What a round depends on beside the files themselves.
#[derive(PartialEq, Eq)]
struct Basis {
    fleet: String,
    list: Option<String>,
    is_in_common: bool,
}

fn basis(kept: &Kept) -> Basis {
    let entries = &kept.held.entries;
    Basis {
        fleet: kept.held.head.fleet.clone(),
        list: shared::named(entries),
        is_in_common: shared::is_in_common(entries),
    }
}

/// As many of `wants` as are fetched before they are put in their places, but one at least.
fn batch(wants: &[Want]) -> &[Want] {
    let mut sum = 0;
    let fits = wants.iter().take_while(|want| {
        sum += want.size;
        sum <= BATCH
    });
    let count = fits.count().max(1).min(wants.len());
    wants.get(..count).unwrap_or_default()
}

impl Links {
    /// Keep them the same for as long as the daemon runs.
    pub(super) async fn keep_files(self: Arc<Self>, router: Arc<Router>) {
        let (told, mut edited) = watch::channel(());
        let mut renewed = self.renewed.subscribe();
        let mut watcher = None;
        loop {
            if watcher.is_none() {
                let told = told.clone();
                let tell = move || told.send_replace(());
                watcher = shared::watch(&self.home, &self.env, tell);
            }
            edited.mark_unchanged();
            let is_done = self.files_in_step(&router).await;
            renewed.mark_unchanged();
            let after = self.kept().map(|kept| basis(&kept));
            let is_other = |links: &Self| links.kept().map(|kept| basis(&kept)) != after;
            let is_told = is_done && watcher.is_some();
            let wait = sleep(if is_told { LOOK } else { self.pace.again });
            tokio::pin!(wait);
            loop {
                tokio::select! {
                    _ = edited.changed() => {
                        while let Ok(Ok(())) = timeout(self.pace.quiet, edited.changed()).await {}
                        break;
                    }
                    _ = renewed.changed() => if is_other(&self) { break },
                    () = &mut wait => break,
                }
            }
        }
    }

    /// Fetch and settle until nothing is left; `false`: something is that no machine has now.
    async fn files_in_step(self: &Arc<Self>, router: &Arc<Router>) -> bool {
        let since = Instant::now();
        let mut list = Named::ByTheStore;
        // What was fetched and is not in its place all the same is not fetched for ever.
        let mut had = BTreeSet::new();
        loop {
            let mut settled = self.settle_files(router, list.clone()).await;
            settled.wants.retain(|want| !had.contains(&want.sha));
            let Some(stock) = settled.stock.filter(|_| !settled.wants.is_empty()) else {
                return settled.hindered.is_empty();
            };
            let wants = batch(&settled.wants);
            let (found, there) = self.gets(wants, &stock).await;
            if settled.lacks_the_list {
                if found == 0 {
                    list = self.instead(since, there).await;
                }
            } else if found == 0 {
                return false;
            } else {
                had.extend(wants.iter().map(|want| want.sha.clone()));
            }
        }
    }

    /// What counts while nobody has the list that the store names.
    async fn instead(&self, since: Instant, there: Option<String>) -> Named {
        if there.is_some() || since.elapsed() > MISSED {
            return Named::Instead(there);
        }
        sleep(self.pace.look).await;
        Named::ByTheStore
    }

    async fn settle_files(self: &Arc<Self>, router: &Arc<Router>, list: Named) -> Settled {
        let (home, env) = (self.home.clone(), self.env.clone());
        let settled = pool::blocking(move || shared::settle(&home, &env, &list)).await;
        let settled = settled.unwrap_or_else(|why| Settled {
            hindered: vec![why],
            ..Settled::default()
        });
        for why in &settled.hindered {
            tracing::warn!(%why, "a shared file is not the same here");
        }
        if settled.took > 0 {
            tracing::info!(
                files = settled.took,
                "shared files of another machine are here"
            );
        }
        self.state().files = Files {
            stock: settled.stock.clone(),
            wants: settled.wants.len(),
            bytes: settled.wants.iter().map(|want| want.size).sum(),
            hindered: settled.hindered.clone(),
            beside: settled.beside.clone(),
        };
        if settled.gave {
            self.read_again(router).await;
        }
        settled
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_batch_is_never_empty_and_ends_where_it_is_enough() {
        let want = |size| Want {
            sha: String::new(),
            size,
            by: String::new(),
        };
        let sizes =
            |sizes: &[u64]| batch(&sizes.iter().copied().map(want).collect::<Vec<_>>()).len();
        assert_eq!(sizes(&[]), 0);
        assert_eq!(sizes(&[BATCH * 2, 1]), 1);
        assert_eq!(sizes(&[BATCH / 2, BATCH / 2, 1]), 2);
    }
}
