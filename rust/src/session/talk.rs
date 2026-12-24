//! A session as a program on this machine talks to it: through the daemon's API, whichever
//! daemon that is by the time it answers.

use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::block::Block;
use super::ids::{ItemId, OrderId, SessionId};
use crate::model::api::{ApiError, Client, ErrorKind};
use crate::model::paths::Home;

/// How long a daemon that went away in the middle may take to come back.
const AWAY: Duration = Duration::from_mins(10);
const AGAIN: Duration = Duration::from_millis(300);

#[derive(Debug, Clone)]
pub struct Talk {
    home: Home,
    pub id: SessionId,
    /// Who talks, as the session's log names it: `terminal`, `mcp`.
    at: &'static str,
    /// The last event heard.
    seq: u64,
}

impl Talk {
    /// Open a session with what `open` says of it (`cwd`, `harness`, `profile` and the like).
    pub fn open(home: &Home, at: &'static str, mut open: Value) -> Result<Self, ApiError> {
        let id = SessionId::fresh();
        if let Some(open) = open.as_object_mut() {
            open.insert("id".to_owned(), json!(id));
        }
        Client::connect(home)?.post("sessions", &open)?;
        Ok(Self {
            home: home.clone(),
            id,
            at,
            seq: 0,
        })
    }

    /// Go on with one that exists, from where it is now.
    pub fn resume(home: &Home, at: &'static str, id: SessionId) -> Result<Self, ApiError> {
        let shown = Client::connect(home)?.get(&format!("sessions/{id}"))?;
        let seq = shown.pointer("/now/seq").and_then(Value::as_u64);
        Ok(Self {
            home: home.clone(),
            id,
            at,
            seq: seq.unwrap_or_default(),
        })
    }

    fn order(&self, id: &OrderId, mut what: Value) -> Result<(), ApiError> {
        if let Some(what) = what.as_object_mut() {
            what.insert("id".to_owned(), json!(id));
            what.insert("at".to_owned(), json!(self.at));
        }
        let path = format!("sessions/{}/orders", self.id);
        Client::connect(&self.home)?.post(&path, &what).map(|_| ())
    }

    /// Say something; what comes of it carries the name returned.
    pub fn say(&self, content: &[Block]) -> Result<ItemId, ApiError> {
        let id = OrderId::fresh();
        self.order(&id, json!({ "do": "say", "content": content }))?;
        Ok(ItemId(id.0))
    }

    /// Set options of its harness.
    pub fn set(&self, values: &Value) -> Result<(), ApiError> {
        self.order(&OrderId::fresh(), json!({ "do": "set", "values": values }))
    }

    pub fn stop(&self) -> Result<(), ApiError> {
        self.order(&OrderId::fresh(), json!({ "do": "stop" }))
    }

    /// Everything that happens from here on, as the API gives it, until `take` has enough. A
    /// daemon that is replaced meanwhile is waited for, and read on where this was.
    pub fn follow(&mut self, take: &mut dyn FnMut(Value) -> bool) -> Result<(), ApiError> {
        let mut away: Option<Instant> = None;
        loop {
            let path = format!("sessions/{}/events?after={}", self.id, self.seq);
            let (before, mut enough) = (self.seq, false);
            let followed = Client::connect(&self.home).and_then(|client| {
                client.follow(&path, |value| {
                    if let Some(seq) = value.get("seq").and_then(Value::as_u64) {
                        self.seq = seq;
                    }
                    enough = !take(value);
                    !enough
                })
            });
            if enough {
                return Ok(());
            }
            if let Err(error) = followed
                && error.kind != ErrorKind::Upstream
            {
                return Err(error);
            }
            if self.seq > before {
                away = None;
            }
            if away.get_or_insert_with(Instant::now).elapsed() > AWAY {
                return Err(
                    ApiError::new(ErrorKind::Upstream, "The cdeck daemon went away.")
                        .with_hint(format!("The session is {}.", self.id)),
                );
            }
            std::thread::sleep(AGAIN);
        }
    }
}
