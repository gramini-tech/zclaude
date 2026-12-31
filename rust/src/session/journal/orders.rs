//! What an order leaves in the log.

use serde_json::Value;

use super::{Inner, Taken, late, unwritten};
use crate::session::ask::{Ask, Stops, Want};
use crate::session::block::Block;
use crate::session::event::{Author, Body, Event};
use crate::session::ids::{AskId, ItemId, OrderId};
use crate::session::order::Refused;
use crate::session::pile::{INLINE_MAX, Piles};

/// What the person had passed on; its value is the order's id.
pub const NOTE: &str = "noted";

/// Ends the id of a note that says no more than that the person still waits for an answer.
const STILL: char = '!';

/// The id of the note that `id`, what the person has said, still waits.
#[must_use]
pub fn still(id: &str) -> String {
    format!("{id}{STILL}")
}

/// What still waits, where `body` is a note that says so.
#[must_use]
pub fn still_of(body: &Body) -> Option<&str> {
    match body {
        Body::Told { key, value, .. } if key == NOTE => value.as_str()?.strip_suffix(STILL),
        _ => None,
    }
}

/// What there is to know beside the words of event `upto`, and was not told with any before them.
#[must_use]
pub fn noted(events: &[Event], upto: u64) -> Vec<Block> {
    let before = events.iter().rev().skip_while(|event| event.seq >= upto);
    let since = before.take_while(|event| !matches!(event.body, Body::Said { .. }));
    let mut notes: Vec<Block> = since.filter_map(|event| note_of(&event.body)).collect();
    notes.reverse();
    notes
}

/// The words of `body`, where the person had it passed on. That they still wait is over with the
/// turn that was told so.
#[must_use]
pub fn note_of(body: &Body) -> Option<Block> {
    match body {
        Body::Told { key, text, .. } if key == NOTE && still_of(body).is_none() => {
            Some(Block::text(text))
        }
        _ => None,
    }
}

/// Text that is too long for a line of the log: its start, and the number of all of it.
pub(super) fn short(piles: &Piles, block: &Block) -> Block {
    let Block::Text { text } = block else {
        return block.clone();
    };
    if text.len() <= INLINE_MAX {
        return block.clone();
    }
    match piles.keep(text.as_bytes()) {
        Ok(pile) => {
            let mut cut = INLINE_MAX / 8;
            while !text.is_char_boundary(cut) {
                cut -= 1;
            }
            Block::text(format!(
                "{}\n[pasted, {} bytes; all of it is #{pile}]",
                text.get(..cut).unwrap_or_default(),
                text.len()
            ))
        }
        // Better a long line than a lost word.
        Err(_) => block.clone(),
    }
}

/// The order that `body` came from, where it is one that is taken once.
pub(super) fn item_of(body: &Body) -> Option<ItemId> {
    match body {
        Body::Said { id, .. } | Body::Shown { id, .. } => Some(id.clone()),
        Body::Told { key, value, .. } if key == NOTE => value.as_str().map(ItemId::from),
        _ => None,
    }
}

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

    /// Something to know, once.
    pub(super) fn take_note(&mut self, order: &OrderId, text: &str) -> Result<Taken, Refused> {
        if self.items.contains(&ItemId(order.0.clone())) {
            return Ok(Taken::Again);
        }
        self.write(Body::Told {
            key: NOTE.to_owned(),
            value: Value::String(order.0.clone()),
            text: text.to_owned(),
            quoted: None,
        })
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
