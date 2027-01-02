//! This machine goes out of its fleet, or was taken out.

use std::sync::Arc;

use serde_json::json;

use super::gate::tell_decks;
use super::join::others;
use super::line::Line;
use super::{Kept, Links};
use crate::fleet::entries::{Entries, Kind};
use crate::fleet::store::Store;
use crate::model::api::{ApiError, Reply};
use crate::model::pool;
use crate::model::time::now_ms;
use crate::router::server::Router;
use crate::wire::made::Named;

impl Links {
    /// Take a machine out: its key is never taken again.
    pub(super) async fn remove(
        self: &Arc<Self>,
        router: &Arc<Router>,
        name: Option<&str>,
    ) -> Reply {
        let (id, label) = self.named(name)?;
        let label_there = label.clone();
        if Some(&id) == self.me().as_ref() {
            return Err(ApiError::invalid("That is this machine.")
                .with_hint("It leaves with `cdeck fleet leave`."));
        }
        let out = move |entries: &Entries| {
            let gone = entries.taken_out(&label_there);
            // It had the key of the six digits too, and the one that signs the notices: the owner
            // makes another of the first, and the next browser that asks gets another of the second.
            let (code, push) = (Kind::Code.alone(), Kind::Push.alone());
            vec![(Kind::Gone.of(id), Some(gone)), (code, None), (push, None)]
        };
        let had_code = self.has_code();
        let done = self.with_store(router, move |store| store.change(out));
        let done = done.await;
        done.map_err(ApiError::internal)?;
        self.signs_browsers_out().await;
        Ok(json!({ "removed": label, "had_code": had_code }))
    }

    /// Go out of the fleet: the others are told, and this machine has a fleet and a key of its own
    /// again. The answer says whether they heard it.
    pub(super) async fn leave(self: &Arc<Self>, router: &Arc<Router>) -> Reply {
        let kept = self.kept_or().map_err(ApiError::conflict)?;
        let name = kept.held.head.name.clone();
        let is_told = others(&kept) == 0 || self.tells_that_it_goes(&kept).await;
        let done = self.alone_again(router, kept).await;
        self.state().is_ending = false;
        done.map_err(ApiError::internal)?;
        Ok(json!({ "left": name, "told": is_told }))
    }

    /// Another one leads first, if this machine does, and writes down that it is gone.
    async fn tells_that_it_goes(&self, kept: &Kept) -> bool {
        let me = &kept.store.keys.id;
        self.goodbye().await;
        let mut rows = self.news.changes();
        let other = async {
            loop {
                rows.mark_unchanged();
                let mut up = self.up().into_iter();
                if let Some(leader) = up.find(|one| self.term_of(one).is_some()) {
                    return leader;
                }
                // Its other end is held by these links.
                let _ = rows.changed().await;
            }
        };
        let Ok(leader) = tokio::time::timeout(self.pace.silent, other).await else {
            return false;
        };
        let mut gone = Entries::default();
        let is = json!({ "label": kept.book.me.is.label });
        gone.put(Kind::Gone.of(&**me), Some(is), me, now_ms());
        self.send_to(&leader, kept, &gone).await.is_ok()
    }

    async fn alone_again(
        self: &Arc<Self>,
        router: &Arc<Router>,
        kept: Arc<Kept>,
    ) -> Result<(), String> {
        let (store, home): (Store, _) = (kept.store.clone(), self.home.clone());
        let left = pool::blocking(move || store.leave(&home).map(|_| ())).await;
        self.read_again(router).await;
        tell_decks(router);
        left.map_err(|trouble| trouble.to_string())
    }

    /// A machine hung up on this one at once: if that is because this one was taken out of the
    /// fleet, it goes.
    pub(super) async fn ask_if_out(self: &Arc<Self>, line: &Line, router: &Arc<Router>) {
        let peer = line.peer();
        let Some(kept) = self.kept() else {
            return;
        };
        let theirs = Some(peer.key().clone());
        let asked = self
            .knock_at(&peer.is.addresses, peer.is.port, theirs)
            .await;
        let Ok((mut gate, _)) = asked else {
            return;
        };
        let fleet = kept.held.head.fleet.clone();
        let is_out = gate.find(Named { fleet }).await;
        if is_out.is_ok_and(|found| found.into_inner().is_out) {
            let name = kept.held.head.name.clone();
            tracing::warn!(fleet = %name, "this machine was taken out of its fleet");
            if self.alone_again(router, kept).await.is_ok() {
                self.state().taken_out_of = Some(name);
            }
        }
    }
}
