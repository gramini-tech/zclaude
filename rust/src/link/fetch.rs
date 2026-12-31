//! The leader's version of the store, taken from whichever machine has it.

use std::sync::Arc;

use serde_json::Value;

use super::Links;
use super::share::{STORE, joined};
use crate::fleet::store::{Sealed, Sent};
use crate::router::server::Router;
use crate::wire::made::fleet_client::FleetClient;
use crate::wire::over::MOST;

impl Links {
    /// Take the leader's version from the leader, or from another machine that has the same.
    pub(super) async fn fetch(
        self: &Arc<Self>,
        theirs: &Value,
        leader: &str,
        sent: Option<Sent>,
        router: &Arc<Router>,
    ) -> Result<(), String> {
        let is_said = |machine: &String| self.news.one(machine, STORE).as_ref() == Some(theirs);
        let has_it = |machine: &String| machine == leader || is_said(machine);
        let mut from: Vec<String> = self.up().into_iter().filter(has_it).collect();
        from.sort_by_key(|machine| machine != leader);
        let mut why = "no machine that has the leader's store is reached".to_owned();
        for machine in from {
            match self.fetched_from(&machine).await {
                Ok(Some(sealed)) => {
                    let taken = self.with_store(router, move |store| match &sent {
                        Some(sent) => store.take_after(&sealed, sent),
                        None => store.take(&sealed),
                    });
                    return taken.await.map(|_| ());
                }
                Ok(None) => return Ok(()),
                Err(error) => why = error,
            }
        }
        Err(why)
    }

    /// The version that `machine` has, if it is another one than this machine's.
    async fn fetched_from(&self, machine: &str) -> Result<Option<Sealed>, String> {
        let over = self.line_to(machine).and_then(|line| line.over());
        let over = over.ok_or("the line to it is gone")?;
        let mut client = FleetClient::new(over).max_decoding_message_size(MOST);
        let head = self.kept().map(|kept| kept.held.head.clone());
        let told = client.store(head.unwrap_or_default()).await;
        let told = told.map_err(|error| error.message().to_owned())?;
        joined(told.into_inner()).await
    }
}
