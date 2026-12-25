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
/// The first wait before the daemon is dialled again, and the longest.
const AGAIN: Duration = Duration::from_millis(300);
const LONGEST: Duration = Duration::from_secs(5);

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

    fn order(&self, id: &OrderId, what: Value) -> Result<(), ApiError> {
        order(&Client::connect(&self.home)?, self.at, &self.id, id, what)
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
        let (home, id) = (&self.home, &self.id);
        let mut away: Option<Instant> = None;
        let mut lost = false;
        listen(
            &|| Client::connect(home),
            id,
            &mut self.seq,
            &mut |heard| match heard {
                Heard::Here(_) => {
                    away = None;
                    true
                }
                Heard::Said(value) => take(value),
                Heard::Away => {
                    lost = away.get_or_insert_with(Instant::now).elapsed() > AWAY;
                    !lost
                }
            },
        )?;
        if lost {
            return Err(
                ApiError::new(ErrorKind::Upstream, "The cdeck daemon went away.")
                    .with_hint(format!("The session is {}.", self.id)),
            );
        }
        Ok(())
    }
}

/// Give `what` to session `to`, from the surface `at`. The same `id` twice is one order.
pub fn order(
    client: &Client,
    at: &str,
    to: &SessionId,
    id: &OrderId,
    mut what: Value,
) -> Result<(), ApiError> {
    if let Some(what) = what.as_object_mut() {
        what.insert("id".to_owned(), json!(id));
        what.insert("at".to_owned(), json!(at));
    }
    client
        .post(&format!("sessions/{to}/orders"), &what)
        .map(|_| ())
}

/// What reaches whoever follows a session.
pub enum Heard {
    /// The daemon answers; the session as it is now.
    Here(Value),
    /// An event, or words on their way.
    Said(Value),
    /// The daemon went away. It is dialled again.
    Away,
}

/// Follow session `id` after event `seq`, and from the last event heard after any cut, until
/// `take` has enough. An error is one that dialling again would not mend.
pub fn listen(
    dial: &dyn Fn() -> Result<Client, ApiError>,
    id: &SessionId,
    seq: &mut u64,
    take: &mut dyn FnMut(Heard) -> bool,
) -> Result<(), ApiError> {
    let mut wait = AGAIN;
    loop {
        let (before, mut goes_on) = (*seq, true);
        let followed = dial().and_then(|client| {
            let shown = client.get(&format!("sessions/{id}"))?;
            goes_on = take(Heard::Here(shown));
            if !goes_on {
                return Ok(());
            }
            client.follow(&format!("sessions/{id}/events?after={seq}"), |value| {
                if let Some(at) = value.get("seq").and_then(Value::as_u64) {
                    *seq = at;
                }
                goes_on = take(Heard::Said(value));
                goes_on
            })
        });
        if !goes_on {
            return Ok(());
        }
        if let Err(error) = followed
            && error.kind != ErrorKind::Upstream
        {
            return Err(error);
        }
        if !take(Heard::Away) {
            return Ok(());
        }
        if *seq > before {
            wait = AGAIN;
        }
        std::thread::sleep(wait);
        wait = (wait * 2).min(LONGEST);
    }
}
