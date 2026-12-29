//! The worker's way to the daemon, with the ticket of its session and for that session alone.

use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use reqwest::RequestBuilder;
use serde::de::DeserializeOwned;
use serde_json::Value;

use super::places::{Alive, Places};
use crate::harness::Models;
use crate::native::code::Question;
use crate::session::block::Block;
use crate::session::ids::SessionId;

/// How long the daemon may take: it lets the first of several children go ahead.
const LIMIT: Duration = Duration::from_secs(60);

/// So long it holds what the daemon said of the places: the record grows slowly.
const FRESH: Duration = Duration::from_mins(10);

/// The way to the children, through the daemon.
#[derive(Debug, Default)]
pub struct Team {
    client: OnceLock<reqwest::Client>,
    models: Models,
    /// Where work of each kind goes, and when the daemon said so.
    places: tokio::sync::Mutex<Option<(Instant, Option<Arc<Places>>)>>,
}

impl Team {
    #[must_use]
    pub fn new(models: Models) -> Self {
        Self {
            client: OnceLock::new(),
            models,
            places: tokio::sync::Mutex::default(),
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

    pub(super) async fn post(
        &self,
        parent: &SessionId,
        path: &str,
        body: &Value,
    ) -> Result<Value, String> {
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

    async fn ask<T: DeserializeOwned>(&self, own: &SessionId, what: &str) -> Result<T, String> {
        let asks = |client: &reqwest::Client, api: String| {
            client.get(format!("{api}/sessions/{own}/{what}"))
        };
        let said = self.call(asks).await?;
        serde_json::from_value(said).map_err(|error| error.to_string())
    }

    /// Where the router would have work of each kind done; `None` where it cannot be asked.
    pub async fn places(&self, own: &SessionId) -> Option<Arc<Places>> {
        let mut known = self.places.lock().await;
        if let Some((at, places)) = &*known
            && at.elapsed() < FRESH
        {
            return places.clone();
        }
        let asked = self.ask::<Places>(own, "places").await;
        let asked = asked.inspect_err(|why| tracing::debug!(why, "the places are not known"));
        let places = asked.ok().map(Arc::new);
        *known = Some((Instant::now(), places.clone()));
        places
    }

    /// One step of the person's login to an MCP server (`accounts::servers::Step`).
    pub async fn server_login(&self, own: &SessionId, step: &Value) -> Result<Value, String> {
        let asks = |client: &reqwest::Client, api: String| {
            client.post(format!("{api}/sessions/{own}/mcp")).json(step)
        };
        self.call(asks).await
    }

    /// What language servers say to a question about the code, unless it takes longer than `limit`.
    pub async fn knows(&self, own: &SessionId, asks: &Question, limit: Duration) -> Option<Value> {
        let post = |client: &reqwest::Client, api: String| {
            client.post(format!("{api}/sessions/{own}/code")).json(asks)
        };
        tokio::time::timeout(limit, self.call(post))
            .await
            .ok()?
            .ok()
    }

    /// The last sign of life of each child at work.
    pub async fn alive(&self, own: &SessionId) -> Result<Vec<Alive>, String> {
        self.ask(own, "children").await
    }
}
