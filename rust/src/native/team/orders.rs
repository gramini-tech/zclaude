//! What a session tells its children: to begin, to stop, and all that comes between.

use std::sync::Arc;

use serde_json::{Value, json};

use super::{Start, Team};
use crate::session::block::Block;
use crate::session::ids::{AskId, OrderId, SessionId};
use crate::session::journal::Journal;
use crate::session::order::What;

impl Team {
    /// Open a child and give it its first words; where the router placed it.
    pub async fn start(
        &self,
        parent: &SessionId,
        start: &Start,
        words: &str,
    ) -> Result<Value, String> {
        let mut opened = self.post(parent, "", &json!(start)).await?;
        self.say(parent, &start.id, words).await?;
        Ok(opened
            .get_mut("placed")
            .map(Value::take)
            .unwrap_or_default())
    }

    pub async fn say(
        &self,
        parent: &SessionId,
        child: &SessionId,
        words: &str,
    ) -> Result<(), String> {
        let content = vec![Block::text(words)];
        self.order(parent, child, &What::Say { content }).await
    }

    /// Stop children that nobody waits for any more, without waiting for that either.
    pub fn dismiss(self: &Arc<Self>, journal: &Journal, children: Vec<SessionId>) {
        for child in children {
            let (team, me) = (Arc::clone(self), journal.opened().id.clone());
            tokio::spawn(async move {
                if let Err(why) = team.stop(&me, &child).await {
                    tracing::warn!(%child, why, "a child was not stopped");
                }
            });
        }
    }

    pub async fn stop(&self, parent: &SessionId, child: &SessionId) -> Result<(), String> {
        self.order(parent, child, &What::Stop).await
    }

    /// Answer what a child asked, in words.
    pub async fn answer(
        &self,
        parent: &SessionId,
        child: &SessionId,
        ask: &AskId,
        words: &str,
    ) -> Result<(), String> {
        let answer = What::Answer {
            ask: ask.clone(),
            value: json!(words),
        };
        self.order(parent, child, &answer).await
    }

    /// Have the daemon give an order to a child.
    pub async fn order(
        &self,
        parent: &SessionId,
        child: &SessionId,
        what: &What,
    ) -> Result<(), String> {
        let mut what = serde_json::to_value(what).map_err(|error| error.to_string())?;
        if let Some(what) = what.as_object_mut() {
            what.insert("id".to_owned(), json!(OrderId::fresh()));
        }
        self.post(parent, &format!("/{child}"), &what)
            .await
            .map(|_| ())
    }
}
