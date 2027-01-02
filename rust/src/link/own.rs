//! What this machine says of itself: what it is and has room for, to whom it has a line, and each of
//! its sessions. It is said when it changed; what changes all the time by itself, now and then.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};
use tokio::sync::broadcast::{Receiver, error::RecvError};

use super::Links;
use super::facts::{self, Wrong};
use crate::model::paths::Home;
use crate::model::pool;
use crate::router::server::Router;
use crate::router::sessions::{door, shelf};

/// The names of the rows, and what the names of the sessions' begin with.
pub const IS: &str = "is";
pub const LINES: &str = "lines";
pub const LEADS: &str = "leads";
pub const SESSION: &str = "session/";

/// How often what is always changing is said again: the room, how long ago a session showed a sign.
const NOW_AND_THEN: Duration = Duration::from_secs(30);
/// What of a session changes with each of its events.
const RESTLESS: [&str; 4] = ["at_ms", "seq", "room", "spent"];

/// The sessions as they were said last, by the names of their rows.
#[derive(Default)]
struct Said(BTreeMap<String, (Value, Instant)>);

impl Said {
    /// Whether `value` is worth saying: something else than before, or the same with newer figures
    /// after a while.
    fn is_news(&self, what: &str, value: &Value) -> bool {
        self.0.get(what).is_none_or(|(was, at)| {
            without_figures(was) != without_figures(value)
                || (was != value && at.elapsed() >= NOW_AND_THEN)
        })
    }
}

fn without_figures(session: &Value) -> Value {
    let mut session = session.clone();
    for of in ["", "/now"] {
        let fields = session.pointer_mut(of).and_then(Value::as_object_mut);
        if let Some(fields) = fields {
            fields.retain(|key, _| !RESTLESS.contains(&key.as_str()));
        }
    }
    session
}

/// Whether two readings differ by no more than a gauge trembles: a twentieth, or half of one.
fn is_like(was: &Value, is: &Value) -> bool {
    match (was, is) {
        (Value::Object(was), Value::Object(is)) => are_like(was, is),
        (Value::Array(was), Value::Array(is)) if was.len() == is.len() => {
            was.iter().zip(is).all(|(was, is)| is_like(was, is))
        }
        (Value::Number(was), Value::Number(is)) => {
            let (Some(was), Some(is)) = (was.as_f64(), is.as_f64()) else {
                return was == is;
            };
            let gap = (was - is).abs();
            gap <= 0.5 || gap <= was.abs().max(is.abs()) / 20.0
        }
        _ => was == is,
    }
}

fn are_like(was: &Map<String, Value>, is: &Map<String, Value>) -> bool {
    let one = |(key, is): (&String, &Value)| was.get(key).is_some_and(|was| is_like(was, is));
    was.len() == is.len() && is.iter().all(one)
}

/// So far back a program that was missed is worth a word.
const LATELY_MS: u64 = 7 * 24 * 3_600_000;

/// What is wrong here; `hindered`: what this machine could not make as the fleet's store has it.
fn wrong(home: &Home, whole: &facts::Whole, hindered: &[String]) -> Vec<Wrong> {
    let now = crate::model::time::now_ms().unsigned_abs();
    let missed = shelf::missed(home, now.saturating_sub(LATELY_MS));
    let hindered = hindered.iter().map(|why| Wrong::hindered(why));
    let all = whole.wrong().into_iter().chain(hindered);
    all.chain(missed.into_iter().map(Wrong::missed)).collect()
}

/// This machine, and the room that it has.
pub(super) fn facts_of(home: &Home, router: &Router, hindered: &[String]) -> Value {
    let whole = facts::whole(home.root());
    let (at_work, waiting) = router
        .sessions
        .as_ref()
        .map_or((0, 0), |sessions| sessions.at_work());
    let room = door::room(at_work, waiting, &whole.facts);
    whole.said(room, &wrong(home, &whole, hindered))
}

/// The sessions here, by the names of their rows.
fn sessions_of(home: &Home) -> BTreeMap<String, Value> {
    let named = |row: Value| {
        let id = row.pointer("/opened/id")?.as_str()?;
        Some((format!("{SESSION}{id}"), row))
    };
    shelf::list(home).into_iter().filter_map(named).collect()
}

impl Links {
    /// Say how this machine is and what its sessions do, for as long as the daemon runs. Its
    /// drivers are slow to answer, and no session waits for them.
    pub(super) async fn tell_of_itself(self: Arc<Self>, router: Arc<Router>) {
        let (facts, sessions) = (
            self.tell_facts(&router),
            self.tell_sessions(&router, Said::default()),
        );
        tokio::join!(facts, sessions);
    }

    async fn tell_facts(&self, router: &Arc<Router>) {
        let mut events = router.control.events.subscribe();
        let mut said = Value::Null;
        loop {
            let (home, of) = (self.home.clone(), Arc::clone(router));
            let hindered = self.state().settled.hindered.clone();
            let is = pool::blocking(move || facts_of(&home, &of, &hindered)).await;
            self.tell_if_moved(&mut said, is);
            self.until_it_moves(&mut events).await;
        }
    }

    fn tell_if_moved(&self, said: &mut Value, is: Value) {
        if !is_like(said, &is) {
            self.news.say(IS, Some(&is));
            *said = is;
        }
    }

    async fn tell_sessions(&self, router: &Router, mut said: Said) {
        let mut events = router.control.events.subscribe();
        loop {
            let home = self.home.clone();
            said = self.tell(said, pool::blocking(move || sessions_of(&home)).await);
            self.until_it_moves(&mut events).await;
        }
    }

    /// Wait for an event of a session, or for a while; at least so long that what several events
    /// changed is looked at once.
    async fn until_it_moves(&self, events: &mut Receiver<Value>) {
        let until = Instant::now() + NOW_AND_THEN;
        tokio::time::sleep(self.pace.gap).await;
        tokio::select! {
            () = tokio::time::sleep_until(until.into()) => {}
            () = of_a_session(events) => {}
        }
    }

    fn tell(&self, mut said: Said, sessions: BTreeMap<String, Value>) -> Said {
        let gone = said.0.keys().filter(|what| !sessions.contains_key(*what));
        let gone: Vec<String> = gone.cloned().collect();
        for what in gone {
            self.news.say(&what, None);
            said.0.remove(&what);
        }
        for (what, row) in sessions {
            if said.is_news(&what, &row) {
                self.news.say(&what, Some(&row));
                said.0.insert(what, (row, Instant::now()));
            }
        }
        said
    }
}

/// Wait until something happened in a session of this machine.
async fn of_a_session(events: &mut Receiver<Value>) {
    loop {
        match events.recv().await {
            Ok(event) if event.get("kind") != Some(&json!("session")) => {}
            Ok(_) | Err(RecvError::Lagged(_)) => return,
            Err(RecvError::Closed) => return std::future::pending().await,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_only_trembles_is_no_news() {
        let was =
            json!({ "load": 1.0, "memory": { "free": 1000 }, "programs": ["git"], "room": 3 });
        let with = |path: &str, value: Value| {
            let mut is = was.clone();
            *is.pointer_mut(path).unwrap() = value;
            is_like(&was, &is)
        };
        assert!(with("/load", json!(1.4)) && with("/memory/free", json!(960)));
        assert!(!with("/memory/free", json!(900)) && !with("/room", json!(2)));
        assert!(!with("/programs", json!(["gh"])) && !with("/load", Value::Null));

        let row = |seq: u64, state: &str| json!({ "now": { "seq": seq, "state": state } });
        let mut said = Said::default();
        assert!(said.is_news("session/1", &row(1, "idle")));
        said.0
            .insert("session/1".to_owned(), (row(1, "idle"), Instant::now()));
        assert!(!said.is_news("session/1", &row(2, "idle")));
        assert!(said.is_news("session/1", &row(2, "working")));
        let before = Instant::now().checked_sub(NOW_AND_THEN).unwrap();
        said.0
            .insert("session/1".to_owned(), (row(1, "idle"), before));
        assert!(said.is_news("session/1", &row(2, "idle")), "after a while");
        assert!(!said.is_news("session/1", &row(1, "idle")));
    }
}
