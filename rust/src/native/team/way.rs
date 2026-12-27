//! The worker's way to the daemon, with the ticket of its session and for that session alone.

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use reqwest::RequestBuilder;
use serde_json::{Value, json};

use super::Start;
use crate::harness::Models;
use crate::session::block::Block;
use crate::session::ids::{AskId, OrderId, SessionId};
use crate::session::journal::Journal;

/// How long the daemon may take: it lets the first of several children go ahead.
const LIMIT: Duration = Duration::from_secs(60);

/// The way to the children, through the daemon.
#[derive(Debug, Default)]
pub struct Team {
    client: OnceLock<reqwest::Client>,
    models: Models,
}

impl Team {
    #[must_use]
    pub fn new(models: Models) -> Self {
        Self {
            client: OnceLock::new(),
            models,
        }
    }

    /// Have the daemon answer what `asks` makes of a client and the address of its API.
    async fn call(
        &self,
        asks: impl FnOnce(&reqwest::Client, String) -> RequestBuilder,
    ) -> Result<Value, String> {
        let client = self.client.get_or_init(|| self.models.client());
        let sent = asks(client, format!("{}/__cdeck/api", self.models.base))
            .bearer_auth(&self.models.ticket)
            .timeout(LIMIT)
            .send()
            .await
            .map_err(|_| "the cdeck daemon does not answer".to_owned())?;
        let is_done = sent.status().is_success();
        let said: Value = sent.json().await.unwrap_or_default();
        if is_done {
            return Ok(said);
        }
        let why = said.pointer("/error").and_then(Value::as_str);
        Err(why.unwrap_or("the daemon refused it").to_owned())
    }

    async fn post(&self, parent: &SessionId, path: &str, body: &Value) -> Result<Value, String> {
        let rest = format!("sessions/{parent}/children{path}");
        self.call(|client, api| client.post(format!("{api}/{rest}")).json(body))
            .await
    }

    /// What the session and its children have used, as the daemon has it on record.
    pub async fn used(&self, own: &SessionId) -> Result<Vec<Block>, String> {
        let mut said = self
            .call(|client, api| client.get(format!("{api}/stats?session={own}")))
            .await?;
        let blocks = said.get_mut("blocks").map(Value::take);
        serde_json::from_value(blocks.unwrap_or_default()).map_err(|error| error.to_string())
    }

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
        let what = json!({ "do": "say", "content": [Block::text(words)] });
        self.order(parent, child, what).await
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
        self.order(parent, child, json!({ "do": "stop" })).await
    }

    /// Answer what a child asked, in words.
    pub async fn answer(
        &self,
        parent: &SessionId,
        child: &SessionId,
        ask: &AskId,
        words: &str,
    ) -> Result<(), String> {
        let what = json!({ "do": "answer", "ask": ask, "value": words });
        self.order(parent, child, what).await
    }

    async fn order(
        &self,
        parent: &SessionId,
        child: &SessionId,
        mut what: Value,
    ) -> Result<(), String> {
        if let Some(what) = what.as_object_mut() {
            what.insert("id".to_owned(), json!(OrderId::fresh()));
        }
        self.post(parent, &format!("/{child}"), &what)
            .await
            .map(|_| ())
    }
}
