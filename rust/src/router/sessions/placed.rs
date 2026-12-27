//! Which model a child starts on, and what its work teaches for the next one.

use super::Sessions;
use crate::model::api::ApiError;
use crate::model::tiers::Tier;
use crate::model::time::now_ms;
use crate::native::team::{self, Brief, Start};
use crate::router::placing::{self, Outcome, Placed, Wanted};
use crate::session::event::Event;
use crate::session::ids::{ItemId, SessionId};
use crate::session::log;
use crate::session::options::{self, Chosen};
use crate::session::reading::{Reading as _, live};

impl Sessions {
    /// Which model a child starts on: the router's to say, by what is on record of such work.
    pub(super) fn placed(&self, parent: &SessionId, start: &Start) -> Result<Placed, ApiError> {
        options::check_tier(start.tier.as_deref()).map_err(ApiError::invalid)?;
        let events = log::read(&self.home, parent, 0)?;
        let mut chosen = Chosen::default();
        for event in live(&events) {
            chosen.take(event);
        }
        let wanted = Wanted {
            kind: start.brief.kind(),
            tier: start.tier.as_deref().and_then(Tier::parse),
            has_check: start.brief.check.is_some(),
            parent: chosen
                .tier
                .as_deref()
                .map_or(Tier::T2, |tier| Tier::parse(tier).unwrap_or(Tier::T2)),
        };
        Ok(placing::place_here(&self.home, &wanted))
    }

    /// Put on record how the check of a child's work ended, for the placing of the next.
    pub(super) fn learn(&self, events: &[&Event], answer: &ItemId) {
        let tries = team::tries(events);
        let Some(brief) = Brief::of(events.iter().copied()).filter(|_| !tries.is_empty()) else {
            return;
        };
        let outcome = Outcome {
            id: answer.0.clone(),
            at: now_ms(),
            role: placing::role_here(&self.home, brief.kind()).to_string(),
            tries,
        };
        if let Err(error) = placing::record(&self.home, &outcome) {
            tracing::warn!(%error, "how a child's work ended was not put on record");
        }
    }
}
