//! A new terminal, from the wish of a person to the line of its holder.

use std::sync::Arc;
use std::time::Duration;

use futures_util::future::OptionFuture;

use super::given::Given;
use super::kept::{Terminals, fresh, gone, row};
use super::ticket;
use crate::model::api::{ApiError, Reply};

/// How long a new terminal may take to come.
const COMES: Duration = Duration::from_secs(10);

impl Terminals {
    /// Open one as `given` says, unless there is one already for the question that it is to answer, or
    /// with the id `named`. Who names it can look at it at once, and may ask twice.
    pub async fn open(self: &Arc<Self>, given: Given, named: Option<String>) -> Reply {
        let is_id = |id: &String| id.len() == 16 && id.bytes().all(|b| b.is_ascii_hexdigit());
        if !named.as_ref().is_none_or(is_id) {
            return Err(ApiError::invalid("The id of a terminal is 16 hex digits."));
        }
        let _alone = self.opens.lock().await;
        let asked = given.asked.as_ref().map(|asked| &asked.id);
        let there = asked.and_then(|ask| self.lines.of_ask(ask));
        let there = there.as_ref().or(named.as_ref());
        let there = there.and_then(|id| Some(row(id, &self.facts(id)?)));
        let new = there
            .is_none()
            .then(|| self.begin(given, named.unwrap_or_else(fresh)));
        OptionFuture::from(new)
            .await
            .unwrap_or_else(|| there.ok_or_else(|| ApiError::internal("the terminal is gone")))
    }

    /// Open one as `given` says, and wait until it is there.
    async fn begin(self: &Arc<Self>, given: Given, id: String) -> Reply {
        tracing::info!(
            terminal = id,
            by = given.by,
            folder = given.folder,
            "a terminal is opened"
        );
        let given = Given {
            ticket: ticket(&self.key, &id),
            ..given
        };
        let mut held = self.lines.held.subscribe();
        let runs = tokio::spawn((self.spawn)(given));
        // One that ended well may have left it to another, as on Windows.
        let fails = async {
            if matches!(runs.await, Ok(Ok(()))) {
                std::future::pending::<()>().await;
            }
        };
        let came = tokio::select! {
            came = held.wait_for(|held| held.contains_key(&id)) => came.is_ok(),
            () = fails => false,
            () = tokio::time::sleep(COMES) => false,
        };
        if !came {
            let why =
                "The terminal did not open. `cdeck router status` names the log that says why.";
            return Err(ApiError::internal(why));
        }
        let held = self.lines.held.borrow();
        let line = held.get(&id).ok_or_else(|| gone(&id))?;
        Ok(row(&id, &line.facts))
    }
}
