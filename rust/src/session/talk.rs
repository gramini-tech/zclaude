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
/// How long a new session may take: its project may be cloned first, which has half an hour.
const START: Duration = Duration::from_mins(32);

#[derive(Debug, Clone)]
pub struct Talk {
    home: Home,
    /// The machine it works on, when that is another one: what a call names it by.
    machine: Option<String>,
    pub id: SessionId,
    /// Who talks, as the session's log names it: `terminal`, `mcp`.
    at: &'static str,
    /// The last event heard.
    seq: After,
    /// What its machine works without, in words, when it was opened on another one.
    pub note: Option<String>,
}

/// The daemon here, or the one of `machine` through it.
fn dial(home: &Home, machine: Option<&str>) -> Result<Client, ApiError> {
    let client = Client::connect(home)?;
    Ok(match machine {
        Some(machine) => client.on(machine),
        None => client,
    })
}

impl Talk {
    /// Open a session with what `open` says of it (`cwd`, `harness`, `profile` and the like; `at`
    /// for the machine).
    pub fn open(home: &Home, at: &'static str, mut open: Value) -> Result<Self, ApiError> {
        let id = SessionId::fresh();
        if let Some(open) = open.as_object_mut() {
            open.insert("id".to_owned(), json!(id));
            // Another machine has other folders.
            if open.get("at").is_none_or(Value::is_null) {
                open.insert("path".to_owned(), json!(std::env::var("PATH").ok()));
            }
        }
        let client = Client::connect(home)?.with_timeout(START);
        let opened = client.post("start", &open)?;
        let said = |at: &str| Some(opened.pointer(at)?.as_str()?.to_owned());
        Ok(Self {
            home: home.clone(),
            machine: said("/at/id"),
            id,
            at,
            seq: After::default(),
            note: said("/note"),
        })
    }

    /// Go on with one that exists, on `machine` when that is another one, from where it is now.
    pub fn resume(
        home: &Home,
        at: &'static str,
        machine: Option<&str>,
        id: SessionId,
    ) -> Result<Self, ApiError> {
        let shown = dial(home, machine)?.get(&format!("sessions/{id}"))?;
        let seq = shown.pointer("/now/seq").and_then(Value::as_u64);
        Ok(Self {
            home: home.clone(),
            machine: machine.map(ToOwned::to_owned),
            id,
            at,
            seq: After(seq.unwrap_or_default()),
            note: None,
        })
    }

    /// What every command calls it: its id, after its machine's when that is another one.
    #[must_use]
    pub fn name(&self) -> String {
        match &self.machine {
            Some(machine) => format!("{machine}/{}", self.id),
            None => self.id.to_string(),
        }
    }

    fn client(&self) -> Result<Client, ApiError> {
        dial(&self.home, self.machine.as_deref())
    }

    /// What it waits for before it starts, in words; `None` when it has its place.
    pub fn waits(&self) -> Result<Option<String>, ApiError> {
        Ok(queued(
            &self.client()?.get(&format!("sessions/{}", self.id))?,
        ))
    }

    fn order(&self, id: &OrderId, what: Value) -> Result<(), ApiError> {
        order(&self.client()?, self.at, &self.id, id, what)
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
        let (home, machine, id) = (&self.home, self.machine.as_deref(), &self.id);
        let name = self.name();
        let mut away: Option<Instant> = None;
        let mut lost = false;
        listen(
            &|| dial(home, machine),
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
                    .with_hint(format!("The session is {name}.")),
            );
        }
        Ok(())
    }
}

/// What a session that is `shown` waits for before it starts, in words.
#[must_use]
pub fn queued(shown: &Value) -> Option<String> {
    let now = shown.get("now")?;
    if now.get("state")? != "queued" {
        return None;
    }
    let before = now.get("before").and_then(Value::as_u64).unwrap_or(0);
    Some(match before {
        0 => "It starts when its machine has room.".to_owned(),
        1 => "It starts when its machine has room, after 1 other team.".to_owned(),
        n => format!("It starts when its machine has room, after {n} other teams."),
    })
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

/// How far one of a session's streams was read.
pub trait Place {
    /// The stream from there on, as a call under the session, which is `shown` as it is now.
    fn call(&self, shown: &Value) -> String;
    fn heard(&mut self, said: &Value);
    /// A number that grows with what was heard.
    fn far(&self) -> u64;
}

/// The log itself, after the last event of it that was heard.
#[derive(Debug, Clone, Default)]
pub struct After(pub u64);

impl Place for After {
    fn call(&self, _: &Value) -> String {
        format!("events?after={}", self.0)
    }

    fn heard(&mut self, said: &Value) {
        self.0 = said.get("seq").and_then(Value::as_u64).unwrap_or(self.0);
    }

    fn far(&self) -> u64 {
        self.0
    }
}

/// Follow session `id` from `place`, and from the last thing heard after any cut, until `take` has
/// enough. An error is one that dialling again would not mend.
pub fn listen(
    dial: &dyn Fn() -> Result<Client, ApiError>,
    id: &SessionId,
    place: &mut dyn Place,
    take: &mut dyn FnMut(Heard) -> bool,
) -> Result<(), ApiError> {
    let mut wait = AGAIN;
    loop {
        let (before, mut goes_on) = (place.far(), true);
        let followed = dial().and_then(|client| {
            let shown = client.get(&format!("sessions/{id}"))?;
            let call = place.call(&shown);
            goes_on = take(Heard::Here(shown));
            if !goes_on {
                return Ok(());
            }
            client.follow(&format!("sessions/{id}/{call}"), |value| {
                place.heard(&value);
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
        if place.far() > before {
            wait = AGAIN;
        }
        std::thread::sleep(wait);
        wait = (wait * 2).min(LONGEST);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_that_waits_for_room_says_behind_how_many() {
        let shown = |state: &str, before: u64| json!({"now": {"state": state, "before": before}});
        assert_eq!(queued(&shown("working", 0)), None);
        for (before, end) in [
            (0, "has room."),
            (1, "1 other team."),
            (2, "2 other teams."),
        ] {
            let said = queued(&shown("queued", before)).unwrap();
            assert!(said.ends_with(end), "{said}");
        }
    }
}
