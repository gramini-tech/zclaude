//! The worker's way to the daemon, with the ticket of its session and for that session alone.

use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use super::places::Places;
use crate::harness::Models;
use crate::native::code::Question;
use crate::session::block::Block;
use crate::session::daemon::{Asking, Daemon};
use crate::session::fleet::Around;
use crate::session::ids::{OrderId, SessionId};
use crate::wire::made::{Child, Look, down, up};

/// How long the daemon may take: it lets the first of several children go ahead.
const LIMIT: Duration = Duration::from_secs(60);

/// How long another machine may take to fetch a project that it does not have.
const FETCHED: Duration = Duration::from_mins(31);

/// Why there is no answer.
const AWAY: &str = "the cdeck daemon does not answer";
pub(super) const ELSE: &str = "the cdeck daemon answered something else";
/// How long a request to a model may wait for what the daemon knows of the machines.
const MACHINES: Duration = Duration::from_secs(2);
/// So long it holds what the daemon said of places, and that it could not be reached: both change slowly.
const FRESH: Duration = Duration::from_mins(10);
/// So long what it said of the fleet: the person may have said something to all agents since.
const HEARD: Duration = Duration::from_secs(20);

/// The way to the children, through the daemon.
#[derive(Debug, Default)]
pub struct Team {
    client: OnceLock<reqwest::Client>,
    models: Models,
    daemon: Option<Daemon>,
    /// Where work of each kind goes, and when the daemon said so.
    places: tokio::sync::Mutex<Option<(Instant, Option<Arc<Places>>)>>,
    /// What is around the session in the fleet, and until when that holds.
    machines: tokio::sync::Mutex<Option<(Instant, Option<Around>)>>,
}

impl Team {
    #[must_use]
    pub fn new(models: &Models, daemon: &Daemon) -> Self {
        Self {
            client: OnceLock::new(),
            models: models.clone(),
            daemon: Some(daemon.clone()),
            places: tokio::sync::Mutex::default(),
            machines: tokio::sync::Mutex::default(),
        }
    }

    /// For a session of a harness that leads its children itself: what it says goes to the fleet.
    #[must_use]
    pub fn speaking(models: &Models) -> Self {
        Self {
            models: models.clone(),
            ..Self::default()
        }
    }

    /// Have the daemon answer `path` of its API: a question, or what `body` says.
    async fn call(
        &self,
        limit: Duration,
        path: &str,
        body: Option<&Value>,
    ) -> Result<Value, String> {
        let client = self.client.get_or_init(|| self.models.client());
        let url = format!("{}/__cdeck/api/{path}", self.models.base);
        let request = match body {
            Some(body) => client.post(url).json(body),
            None => client.get(url),
        };
        let sent = request
            .bearer_auth(&self.models.ticket)
            .timeout(limit)
            .send()
            .await
            .map_err(|_| AWAY.to_owned())?;
        let is_done = sent.status().is_success();
        let said: Value = sent.json().await.unwrap_or_default();
        if is_done {
            return Ok(said);
        }
        let why = said.pointer("/error").and_then(Value::as_str);
        Err(why.unwrap_or("the daemon refused it").to_owned())
    }

    /// What the session and its children have used, as the daemon has it on record.
    pub async fn used(&self, own: &SessionId) -> Result<Vec<Block>, String> {
        let path = format!("stats?session={own}");
        let mut said = self.call(LIMIT, &path, None).await?;
        let blocks = said.get_mut("blocks").map(Value::take);
        serde_json::from_value(blocks.unwrap_or_default()).map_err(|error| error.to_string())
    }

    async fn ask<T: DeserializeOwned>(&self, own: &SessionId, what: &str) -> Result<T, String> {
        let path = format!("sessions/{own}/{what}");
        let said = self.call(LIMIT, &path, None).await?;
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

    /// What is around the session in the fleet, as the daemon said last; `None` before it could say so.
    pub async fn around(&self, own: &SessionId) -> Option<Around> {
        let mut known = self.machines.lock().await;
        if let Some((until, around)) = &*known
            && Instant::now() < *until
        {
            return around.clone();
        }
        let path = format!("sessions/{own}/fleet");
        let asked = json!({ "machines": {} });
        let said = self.call(MACHINES, &path, Some(&asked)).await;
        let (around, holds) = match said.map(serde_json::from_value) {
            Ok(Ok(around)) => (Some(around), HEARD),
            // What was known goes on to hold.
            _ => (known.take().and_then(|(_, before)| before), FRESH),
        };
        *known = Some((Instant::now() + holds, around.clone()));
        around
    }

    /// One step of the person's login to an MCP server (`accounts::servers::Step`).
    pub async fn server_login(&self, own: &SessionId, step: &Value) -> Result<Value, String> {
        let path = format!("sessions/{own}/mcp");
        self.call(LIMIT, &path, Some(step)).await
    }

    /// Something of the fleet: its machines, a word to another main agent, a new one. It may have to
    /// fetch a project first, so it takes as long as it takes, unless the turn is stopped.
    pub async fn fleet(&self, own: &SessionId, asked: &Value) -> Result<Value, String> {
        let path = format!("sessions/{own}/fleet");
        self.call(FETCHED, &path, Some(asked)).await
    }

    /// What language servers say to a question about the code, unless it takes longer than `limit`.
    pub async fn knows(&self, own: &SessionId, asks: &Question, limit: Duration) -> Option<Value> {
        let path = format!("sessions/{own}/code");
        self.call(limit, &path, Some(&json!(asks))).await.ok()
    }

    /// The last sign of life of each child at work.
    pub async fn alive(&self) -> Result<Vec<Child>, String> {
        let id = OrderId::fresh().0;
        let look = up::Is::Look(Look { id: id.clone() });
        match self.asks(id, look).await? {
            down::Is::Children(all) => Ok(all.children),
            _ => Err(ELSE.to_owned()),
        }
    }

    /// Ask the daemon something of the children.
    pub(super) async fn asks(&self, id: String, what: up::Is) -> Result<down::Is, String> {
        let mut asking = self.begins(id, what)?;
        let answer = tokio::time::timeout(LIMIT, asking.answer()).await;
        answer.ok().flatten().ok_or_else(|| AWAY.to_owned())
    }

    pub(super) fn begins(&self, id: String, what: up::Is) -> Result<Asking, String> {
        let daemon = self.daemon.as_ref().ok_or(AWAY)?;
        Ok(daemon.ask(id, what))
    }
}
