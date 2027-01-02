//! The calls to the daemon that the screen makes, each after the one before.

use std::sync::mpsc::{Receiver, Sender};
use std::time::Duration;

use serde_json::{Value, json};

use super::run::Dial;
use super::{AT, Msg};
use crate::model::api::{Client, ErrorKind};
use crate::model::paths::Home;
use crate::session::ids::{OrderId, PileId, SessionId};
use crate::session::order::What;

/// One call for the thread that talks to the daemon.
pub(super) enum Job {
    Order {
        to: SessionId,
        order: Value,
    },
    Open(Value),
    Show {
        of: SessionId,
        pile: PileId,
    },
    Commands(SessionId),
    Files {
        of: SessionId,
        like: String,
    },
    /// Somebody is at the keyboard: told to the daemon of this machine.
    Here(Home),
}

/// What that thread, and the others, bring back.
pub(super) enum Back {
    Msg(Msg),
    /// A session was opened: go to it.
    Opened(SessionId),
    Nothing,
}

/// Calls in order. What was sent before the screen went to another session still goes out.
pub(super) fn worker(dial: &Dial, jobs: &Receiver<Job>, back: &Sender<Back>) {
    for job in jobs {
        let _ = back.send(answered(dial, job, back));
    }
}

/// What comes of a call.
fn answered(dial: &Dial, job: Job, back: &Sender<Back>) -> Back {
    let get = |path: &str| dial().and_then(|c| c.get(path)).unwrap_or_default();
    Back::Msg(match job {
        Job::Order { to, order } => ordered(dial, &to, &order, back),
        Job::Open(body) => return opened(dial, &body),
        Job::Here(home) => return is_here(&home),
        // Without these nothing is offered, which says enough.
        Job::Commands(of) => Msg::Commands(get(&format!("sessions/{of}/commands"))),
        Job::Files { of, like } => {
            let query: String = url::form_urlencoded::byte_serialize(like.as_bytes()).collect();
            let found = get(&format!("sessions/{of}/files?like={query}"));
            Msg::Files(like, found)
        }
        Job::Show { of, pile } => {
            let path = format!("sessions/{of}/piles/{pile}");
            let bytes = dial().and_then(|c| c.bytes(&path, super::OUTPUT_MAX));
            bytes.map_or_else(|error| Msg::Notice(error.message), |b| Msg::Output(pile, b))
        }
    })
}

fn is_here(home: &Home) -> Back {
    let told = Client::connect(home).and_then(|c| c.post("inbox/here", &json!({ "at": AT })));
    if let Err(error) = told {
        // It is asked again with a later key, and nothing on the screen rests on it.
        tracing::debug!(%error, "the daemon does not know that somebody is here");
    }
    Back::Nothing
}

fn opened(dial: &Dial, body: &Value) -> Back {
    let id = body.get("id").and_then(Value::as_str).unwrap_or_default();
    match dial().and_then(|c| c.post("sessions", body)) {
        Ok(_) => Back::Opened(SessionId::from(id)),
        Err(error) => Back::Msg(Msg::Notice(error.message)),
    }
}

/// An order is repeated until the daemon hears it: its id makes twice once.
fn ordered(dial: &Dial, to: &SessionId, order: &Value, back: &Sender<Back>) -> Msg {
    let id = order.get("id").and_then(Value::as_str).unwrap_or_default();
    let path = format!("sessions/{to}/orders");
    let result = loop {
        match dial().and_then(|c| c.post(&path, order)) {
            Err(error) if error.kind == ErrorKind::Upstream => {
                let is_heard = back.send(Back::Msg(Msg::Connected(false))).is_ok();
                if !is_heard {
                    break Err(error.message);
                }
                std::thread::sleep(Duration::from_secs(1));
            }
            Ok(v) => break Ok(v.get("taken") != Some(&Value::Bool(false))),
            Err(error) => break Err(error.message),
        }
    };
    Msg::Sent {
        order: id.to_owned(),
        result,
    }
}

/// `what` as an order that the person gives here, and its number.
pub(super) fn order_of(what: &What) -> (String, Value) {
    let id = OrderId::fresh();
    let mut order = serde_json::to_value(what).unwrap_or_default();
    if let Some(fields) = order.as_object_mut() {
        fields.insert("id".to_owned(), json!(id));
        fields.insert("at".to_owned(), json!(AT));
    }
    (id.0, order)
}
