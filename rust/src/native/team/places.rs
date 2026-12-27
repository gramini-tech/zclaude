//! Where the router would have work of each kind done, and what is on record of it. The daemon
//! works it out: the settings and the record are its own, and a container has neither.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::model::kinds::Kind;
use crate::model::tiers::Tier;
use crate::session::ids::SessionId;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Place {
    /// The accounts that do it.
    pub role: String,
    /// Where a child for it would start.
    pub tier: Tier,
    /// In so many minutes nine of ten were done; `None` while too few are on record.
    pub usual_min: Option<u32>,
    /// `T4 1 of 8, T3 7 of 9`: how many checks passed at each model; empty while there is none.
    pub record: String,
}

pub type Places = BTreeMap<Kind, Place>;

/// A child as the daemon knows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Alive {
    pub id: SessionId,
    /// Its last sign of life: an event, a word of its model, or its worker's that a command runs.
    pub at_ms: u64,
    /// It waits for somebody's answer.
    pub is_waiting: bool,
}
