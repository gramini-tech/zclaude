//! What is left of each account, said to the whole fleet. Whichever machine finds a reading old asks
//! the provider; the others have the answer within a moment, and find theirs fresh. So an account is
//! asked for once and not by every machine, and no machine has to be there for it.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use tokio::sync::broadcast::{Receiver, error::RecvError};

use super::Links;
use crate::accounts::list::usage_key;
use crate::accounts::support::registry;
use crate::model::paths::Home;
use crate::model::pool;
use crate::model::readings::{self, Reading, better, is_worth_saying};
use crate::model::registry::Profile;
use crate::model::time::now_js;
use crate::providers::ProviderId;
use crate::router::server::Router;

/// What the names of the rows begin with. The account's own follows.
const USAGE: &str = "usage/";
/// How often it is looked, whatever happens.
const LOOK: Duration = Duration::from_secs(30);
const AGAIN: Duration = Duration::from_secs(1);

/// The best that was said of each account.
fn best(rows: Vec<(String, Value)>, now_ms: f64) -> BTreeMap<String, Reading> {
    let said = rows.into_iter().filter_map(|(key, said)| match said {
        Value::Object(said) => Some((key, said)),
        _ => None,
    });
    said.fold(BTreeMap::new(), |mut best, (key, said)| {
        if let Some(better) = better(best.get(&key), &said, now_ms) {
            best.insert(key, better);
        }
        best
    })
}

/// Where the numbers of the fleet's accounts are filed. A server on this machine has none.
fn keys(home: &Home) -> BTreeSet<String> {
    let is_shared = |profile: &&Profile| profile.provider != ProviderId::Local;
    let all = registry(home).profiles;
    all.iter().filter(is_shared).map(usage_key).collect()
}

/// Wait until the standing of the accounts moved.
async fn of_the_ranking(events: &mut Receiver<Value>) {
    loop {
        match events.recv().await {
            Ok(event) if event.get("kind").and_then(Value::as_str) != Some("ranking") => {}
            Ok(_) | Err(RecvError::Lagged(_)) => return,
            Err(RecvError::Closed) => return std::future::pending().await,
        }
    }
}

impl Links {
    pub(super) async fn tell_usage(self: Arc<Self>, router: Arc<Router>) {
        let mut events = router.control.events.subscribe();
        let mut news = self.news.changes();
        loop {
            news.mark_unchanged();
            let met = self.meet_usage().await;
            if met == Some(true) {
                router.rerank.notify_one();
            }
            // Another program had the cache just then.
            let look = if met.is_none() { AGAIN } else { LOOK };
            // What several replies changed is said at once.
            tokio::time::sleep(self.pace.gap).await;
            tokio::select! {
                () = tokio::time::sleep(look) => {}
                () = of_the_ranking(&mut events) => {}
                // This holds the other end.
                _ = news.changed() => {}
            }
        }
    }

    /// Take what others know better, and say what this machine does. Whether there was any to take;
    /// `None`: this machine's readings could not be looked at.
    async fn meet_usage(&self) -> Option<bool> {
        let now = now_js();
        let told = best(self.news.of_others(USAGE), now);
        let home = self.home.clone();
        let taken = pool::blocking(move || {
            let taken = readings::take(&home, &told, now);
            taken.map(|(cache, is_moved)| (cache.accounts, is_moved, keys(&home), told))
        });
        let (all, is_moved, keys, told) = taken.await?;
        let me = self.me();
        let me = me.as_deref().unwrap_or(super::HERE);
        let said = best(self.news.all(me, USAGE), now);
        for gone in said.keys().filter(|key| !keys.contains(*key)) {
            self.news.say(&format!("{USAGE}{gone}"), None);
        }
        for key in keys {
            let Some(mine) = all.get(&key).and_then(Value::as_object) else {
                continue;
            };
            let is_news = |known| is_worth_saying(known, mine, now);
            if is_news(told.get(&key)) && is_news(said.get(&key)) {
                let row = Value::Object(mine.clone());
                self.news.say(&format!("{USAGE}{key}"), Some(&row));
            }
        }
        Some(is_moved)
    }
}
