//! Orders, and what becomes of them, as they go over a line (`proto/cdeck.proto`). Their content is
//! what the log would hold.

use bytes::Bytes;
use serde::Serialize;
use serde::de::DeserializeOwned;

use super::block::Block;
use super::ids::{OrderId, SessionId};
use super::order::{For, Order, Refused, What};
use crate::wire::made::order::What as Carried;
use crate::wire::made::{self, Author};

/// What the ids of the outputs of a lead's commands begin with, before the id of the order.
pub const LED: &str = "led.";

/// What came of an order that had its effect.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Done {
    /// The last event before it.
    pub since: u64,
    /// What there is to show of it.
    pub shown: Vec<Block>,
}

/// `what` as JSON; nothing where that cannot be, which no type of ours is.
pub fn packed<T: Serialize + ?Sized>(what: &T) -> Bytes {
    serde_json::to_vec(what).unwrap_or_default().into()
}

pub fn unpacked<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, Refused> {
    serde_json::from_slice(bytes).map_err(|error| Refused::Invalid(error.to_string()))
}

/// An order without its sender, whom only the daemon names.
#[must_use]
pub fn asked(session: &SessionId, id: &OrderId, what: &What) -> made::Order {
    let said = packed(what);
    let what = match what.is_for() {
        For::Model => Carried::Task(said),
        For::Code => Carried::Command(said),
    };
    made::Order {
        id: id.0.clone(),
        session: session.0.clone(),
        by: None,
        what: Some(what),
    }
}

#[must_use]
pub fn order(session: &SessionId, order: &Order) -> made::Order {
    let by = Author {
        said: packed(&order.by),
        ..Author::default()
    };
    made::Order {
        by: Some(by),
        ..asked(session, &order.id, &order.what)
    }
}

pub fn what_of(order: &made::Order) -> Result<What, Refused> {
    match &order.what {
        Some(Carried::Task(said) | Carried::Command(said)) => unpacked(said),
        None => Err(Refused::Invalid("there is nothing in it".to_owned())),
    }
}

pub fn order_of(order: &made::Order) -> Result<Order, Refused> {
    let nobody = || Refused::Invalid("nobody is named as its sender".to_owned());
    let by = order.by.as_ref().ok_or_else(nobody)?;
    Ok(Order {
        id: order.id.as_str().into(),
        by: unpacked(&by.said)?,
        what: what_of(order)?,
    })
}

#[must_use]
pub fn outcome(id: &str, done: &Result<Done, Refused>) -> made::Outcome {
    let id = id.to_owned();
    match done {
        Ok(done) => made::Outcome {
            id,
            seq: done.since,
            shown: packed(&done.shown),
            refused: Bytes::new(),
        },
        Err(refused) => made::Outcome {
            id,
            refused: packed(refused),
            ..made::Outcome::default()
        },
    }
}

pub fn outcome_of(outcome: &made::Outcome) -> Result<Done, Refused> {
    if !outcome.refused.is_empty() {
        return Err(unpacked(&outcome.refused).unwrap_or_else(|unread| unread));
    }
    Ok(Done {
        since: outcome.seq,
        shown: unpacked(&outcome.shown)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::event::Author;
    use serde_json::json;

    #[test]
    fn an_order_and_its_outcome_come_over_as_they_went() {
        let say = json!({ "do": "say", "content": [{ "kind": "text", "text": "hi" }] });
        for (what, is_task) in [(say, true), (json!({ "do": "stop" }), false)] {
            let sent = Order {
                id: "o1".into(),
                by: Author::Session {
                    session: "p".into(),
                },
                what: serde_json::from_value(what).unwrap(),
            };
            let over = order(&"k".into(), &sent);
            assert_eq!(matches!(over.what, Some(Carried::Task(_))), is_task);
            assert_eq!(order_of(&over), Ok(sent));
            assert!(order_of(&made::Order { by: None, ..over }).is_err());
        }
        let done = Done {
            since: 7,
            shown: vec![Block::text("3 passed")],
        };
        for done in [Ok(done), Ok(Done::default()), Err(Refused::Over)] {
            assert_eq!(outcome_of(&outcome("o1", &done)), done);
        }
    }
}
