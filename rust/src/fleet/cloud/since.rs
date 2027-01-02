//! From when on a sign-in counts. A later one shuts out every earlier, and so the machine that has it.

use serde_json::json;

use super::Cloud;
use super::document::count;
use super::writing::Write;
use crate::fleet::google::{Done, Fault};

impl Cloud {
    /// Begin the person's part of the store, where there is none yet: every sign-in counts.
    ///
    /// # Errors
    ///
    /// The store did not take it.
    pub async fn begins(&self) -> Done<()> {
        match self.since().await {
            Ok(Some(_)) => return Ok(()),
            // Where there is none, nobody may look for it, as if they were shut out.
            Ok(None) | Err(Fault::Out(_)) => {}
            Err(fault) => return Err(fault),
        }
        let fields = json!({ "since": count(0) });
        let body = json!({ "update": { "name": self.account.person(), "fields": fields },
            "currentDocument": { "exists": false } });
        if self.account.commit(vec![body]).await? {
            return Ok(());
        }
        // There is one, which another machine made meanwhile or which does not count this sign-in.
        self.since().await.map(drop)
    }

    /// Let no sign-in count that is older than this one, which was made at `seconds`.
    ///
    /// # Errors
    ///
    /// The older ones may still count.
    pub async fn shuts_out_the_older(&self, seconds: u64) -> Done<()> {
        let fields = json!({ "since": count(seconds) });
        let is_done = self
            .writes(vec![Write::Put(self.account.person(), fields)])
            .await?;
        let why = || Fault::Refused("the older sign-ins were not ended".to_owned());
        is_done.then_some(()).ok_or_else(why)
    }

    /// From when on a sign-in counts, in seconds; `None`: nobody said yet.
    ///
    /// # Errors
    ///
    /// The store did not say. [`Fault::Out`]: this one does not count.
    pub async fn since(&self) -> Done<Option<u64>> {
        let there = self.account.document(&self.account.person()).await?;
        Ok(there.and_then(|(person, _)| person.fields.count("since")))
    }
}
