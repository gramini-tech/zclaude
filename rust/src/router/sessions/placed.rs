//! Which model a child starts on, and what its work teaches for the next one.

use std::sync::Arc;

use serde_json::json;

use super::{Open, Sessions};
use crate::model::api::{ApiError, Reply};
use crate::model::tiers::Tier;
use crate::model::time::now_ms;
use crate::native::team::{self, Brief, Start};
use crate::router::placing::{self, Outcome, Placed, Wanted};
use crate::session::container::{NONE, Room};
use crate::session::event::{Event, Opened};
use crate::session::ids::{ItemId, SessionId};
use crate::session::log;
use crate::session::options::{self, Chosen};
use crate::session::reading::{Reading as _, live};

impl Sessions {
    /// Which model a child starts on: the router's to say, by what is on record of such work.
    fn placed(&self, parent: &SessionId, start: &Start) -> Result<Placed, ApiError> {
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

    /// Whose child it is, and the model it is to start on.
    pub(super) fn place(
        &self,
        parent: &SessionId,
        start: &Start,
    ) -> Result<(Opened, Placed), ApiError> {
        let from = self.opened(parent)?;
        if from.parent.is_some() {
            return Err(ApiError::invalid("a child starts no children"));
        }
        let placed = self.placed(parent, start)?;
        Ok((from, placed))
    }

    pub(super) fn open_placed(
        self: &Arc<Self>,
        from: Opened,
        start: Start,
        placed: &Placed,
    ) -> Reply {
        let mut opened = self.open(Open {
            id: start.id,
            cwd: from.cwd,
            from: None,
            harness: Some(from.harness),
            profile: from.profile,
            tier: Some(placed.tier.clone()),
            room: Room::read(&self.home, &from.id),
            // Never one of its own where the parent has none.
            image: Some(from.image.unwrap_or_else(|| NONE.to_owned())),
            path: from.path,
            set: start.set.into_iter().collect(),
            born: Some((from.id, start.brief)),
        })?;
        if let Some(opened) = opened.as_object_mut() {
            opened.insert("placed".to_owned(), json!(placed));
        }
        Ok(opened)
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
