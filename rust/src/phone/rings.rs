//! A browser of the browser deck that rings: what the fleet's store keeps of it, so that whichever
//! machine leads goes on where the one before it was.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::notices::Notice;
use super::push::Address;
use super::turns::Wish;
use super::{Seen, Wanted};
use crate::model::api::ApiError;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rings {
    #[serde(flatten)]
    pub at: Address,
    #[serde(flatten)]
    wish: Wish,
    /// What it was told and may still be so. `None`: it was only just turned on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    told: Option<BTreeSet<String>>,
    /// Why the last notice did not arrive.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    fault: Option<String>,
}

/// What a page asks for. `was`: what it had before.
pub fn asked(body: Value, was: Option<&Rings>) -> Result<Rings, ApiError> {
    let (at, wish) = Wanted::read(body)?;
    Ok(new(at, wish, was))
}

#[must_use]
pub fn new(at: Address, wish: Wish, was: Option<&Rings>) -> Rings {
    Rings {
        at,
        wish,
        told: was.and_then(|was| was.told.clone()),
        fault: None,
    }
}

/// Whether notices reach `at`, where `was` is what there was before.
#[must_use]
pub fn is_reached(at: &Address, was: Option<&Rings>) -> bool {
    was.is_some_and(|was| was.at == *at && was.fault.is_none())
}

/// The same once the last notice went so. `None`: nothing is otherwise.
#[must_use]
pub fn after(was: &Rings, went: Result<(), String>) -> Option<Rings> {
    let fault = went.err();
    (fault != was.fault).then(|| Rings {
        fault,
        ..was.clone()
    })
}

impl Rings {
    /// What is new for it, and what is to be written down before it is told. What is so no more goes
    /// with the next notice: it is never told again, and need not be written for its own sake.
    fn turn(&self, seen: &Seen) -> (Option<Self>, Vec<Notice>, Option<i64>) {
        let turn = self.wish.turn(self.told.as_ref(), &seen.read, seen.when);
        let is_other = self.told.is_none() || !turn.new.is_empty();
        let next = is_other.then(|| Self {
            told: Some(turn.told),
            ..self.clone()
        });
        (next, turn.new, turn.next_ms)
    }
}

/// For the surfaces: neither its address nor its keys.
#[must_use]
pub fn said(rings: &Rings) -> Value {
    json!({ "finished": rings.wish.finished, "quiet": rings.wish.quiet, "fault": rings.fault })
}

/// What one look comes to for all browsers that ring, by their keys.
pub struct Turns {
    /// What is to be written down first.
    pub written: Vec<(String, Rings)>,
    pub new: Vec<(String, Notice)>,
    /// How long until something more is due.
    pub next_ms: Option<i64>,
}

impl Turns {
    #[must_use]
    pub fn of(bells: Vec<(String, Rings)>, seen: &Seen) -> Self {
        let mut all = Self {
            written: Vec::new(),
            new: Vec::new(),
            next_ms: seen.read.next_ms,
        };
        for (key, rings) in bells {
            let (written, new, next_ms) = rings.turn(seen);
            all.next_ms = [all.next_ms, next_ms].into_iter().flatten().min();
            all.new
                .extend(new.into_iter().map(|notice| (key.clone(), notice)));
            all.written.extend(written.map(|rings| (key, rings)));
        }
        all
    }
}
