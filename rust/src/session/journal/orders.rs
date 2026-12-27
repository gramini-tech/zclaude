//! What an order leaves in the log.

use serde_json::Value;

use super::{Inner, Taken, late, unwritten};
use crate::session::ask::{Ask, Stops, Want};
use crate::session::block::Block;
use crate::session::event::{Author, Body};
use crate::session::ids::{AskId, ItemId, OrderId};
use crate::session::order::Refused;

impl Inner {
    pub(super) fn write(&mut self, body: Body) -> Result<Taken, Refused> {
        self.append(body, None).map_err(unwritten)?;
        Ok(Taken::New)
    }

    /// Something is said, under the order's own id: said twice it is there once.
    pub(super) fn take_words(
        &mut self,
        order: &OrderId,
        by: &Author,
        content: Vec<Block>,
    ) -> Result<Taken, Refused> {
        let id = ItemId(order.0.clone());
        if self.items.contains(&id) {
            return Ok(Taken::Again);
        }
        if content.is_empty() {
            return Err(Refused::Invalid("there is nothing in it".to_owned()));
        }
        let by = by.clone();
        self.write(Body::Said { id, by, content })
    }

    /// The question that an answer is for, and what was assumed instead of one.
    fn asked_of(&self, ask: &AskId) -> Result<(Ask, Option<Value>), Refused> {
        let open = self.asked.get(ask);
        let open = open.ok_or_else(|| Refused::NoAsk(ask.clone()))?;
        let assumed = self.assumed.get(ask).cloned();
        if assumed.is_none() && self.answered.contains(ask) {
            return Err(Refused::Answered(ask.clone()));
        }
        Ok((open.clone(), assumed))
    }

    pub(super) fn take_answer(
        &mut self,
        ask: &AskId,
        value: &Value,
        by: &Author,
    ) -> Result<Taken, Refused> {
        let (open, assumed) = self.asked_of(ask)?;
        open.check(value).map_err(Refused::Invalid)?;
        self.write(Body::Answered {
            ask: ask.clone(),
            by: by.clone(),
            value: open.loggable(value),
            assumed: false,
        })?;
        // Leave that nothing waits for is no news to the model.
        let is_leave = matches!(open.want, Want::Permit { .. });
        let was_waited_for = open.stops == Stops::All && assumed.is_none();
        if is_leave || was_waited_for || assumed.as_ref() == Some(value) {
            return Ok(Taken::New);
        }
        // The team went on: it reads this like anything else that is said to it.
        let words = late(&open, value, assumed.as_ref());
        self.write(Body::Said {
            id: ItemId::of_answer(ask),
            by: by.clone(),
            content: vec![Block::text(words)],
        })
    }
}
