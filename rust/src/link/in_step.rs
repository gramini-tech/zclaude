//! Keeping the fleet's store in step. The leader makes each new version; every other machine brings its
//! changes to it, and takes what came of them from whichever machine has it already.

use std::sync::Arc;
use std::time::Duration;

use super::Links;
use super::line::Line;
use super::share::{Kept, STORE, row_of};
use crate::fleet::entries::Entries;
use crate::fleet::store::{Held, Sent, Store};
use crate::router::server::Router;
use crate::wire::made;
use crate::wire::made::fleet_client::FleetClient;

/// Tried this often without a change: a call that failed, a machine that was busy.
const AGAIN: Duration = Duration::from_secs(30);

impl Links {
    /// Keep this copy in step with the leader's, for as long as the daemon runs.
    pub(super) async fn share(self: Arc<Self>, router: Arc<Router>) {
        let mut rows = self.news.changes();
        let (mut leads, mut kept) = (self.leads.subscribe(), self.renewed.subscribe());
        loop {
            rows.mark_unchanged();
            leads.mark_unchanged();
            kept.mark_unchanged();
            if let Err(why) = self.agree(&router).await {
                tracing::info!(%why, "the store is not in step with the leader's yet");
                tokio::time::sleep(self.pace.gap).await;
            }
            tokio::select! {
                _ = rows.changed() => {}
                _ = leads.changed() => {}
                _ = kept.changed() => {}
                () = tokio::time::sleep(AGAIN) => {}
            }
        }
    }

    async fn agree(self: &Arc<Self>, router: &Arc<Router>) -> Result<(), String> {
        let (Some(kept), Some(leader)) = (self.kept(), self.leader()) else {
            return Ok(());
        };
        if leader == kept.store.keys.id {
            self.leads_on(&kept, router).await
        } else {
            self.follows(&kept, &leader, router).await
        }
    }

    /// The leader's part: a new version, if anything waits or this machine did not lead before.
    async fn leads_on(self: &Arc<Self>, kept: &Kept, router: &Arc<Router>) -> Result<(), String> {
        let Held { head, waiting, .. } = &kept.held;
        let me = &kept.store.keys.id;
        let is_mine = |term: &u64| head.signer == *me && head.term == *term;
        match self.term_of(me) {
            Some(term) if !is_mine(&term) || !waiting.0.is_empty() => {
                let made = move |store: &Store| store.lead(term, Entries::default());
                self.with_store(router, made).await.map(|_| ())
            }
            _ => Ok(()),
        }
    }

    async fn follows(
        self: &Arc<Self>,
        kept: &Kept,
        leader: &str,
        router: &Arc<Router>,
    ) -> Result<(), String> {
        let sent = self.hand_in(kept, leader).await?;
        let made = sent.as_ref().map(|sent| row_of(&sent.made));
        let theirs = made.or_else(|| self.news.one(leader, STORE));
        match (theirs, sent) {
            (Some(theirs), sent) if theirs != row_of(&kept.held.head) => {
                self.fetch(&theirs, leader, sent, router).await
            }
            (_, Some(sent)) => {
                let done = self.with_store(router, move |store| store.has_after_all(&sent));
                done.await
            }
            _ => Ok(()),
        }
    }

    pub(super) fn line_to(&self, machine: &str) -> Option<Arc<Line>> {
        let state = self.state();
        let line = state.lines.get(machine).map(Arc::clone);
        line.filter(|line| line.is_up())
    }

    /// Bring what was changed here to the leader, if anything was.
    async fn hand_in(&self, kept: &Kept, leader: &str) -> Result<Option<Sent>, String> {
        let entries = kept.held.waiting.clone();
        if entries.0.is_empty() {
            return Ok(None);
        }
        let made = self.send_to(leader, kept, &entries).await?;
        Ok(Some(Sent { entries, made }))
    }

    /// Give the leader `changed` to write down; the version in which it did.
    pub(super) async fn send_to(
        &self,
        leader: &str,
        kept: &Kept,
        changed: &Entries,
    ) -> Result<made::Head, String> {
        let line = self.line_to(leader).and_then(|line| line.over());
        let member = kept.held.entries.member(leader);
        let (Some(over), Some(member)) = (line, member) else {
            return Err("there is no line to the leader".to_owned());
        };
        let sealed = Store::sealed_for(changed, &member).ok_or("it could not be sealed")?;
        let sealed = sealed.into();
        let mut client = FleetClient::new(over);
        let taken = client.change(made::Entries { sealed }).await;
        let made = taken.map(tonic::Response::into_inner);
        made.map_err(|why| why.message().to_owned())
    }
}
