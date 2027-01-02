//! Which model a child starts on.

use std::sync::Arc;

use serde_json::json;

use super::{Open, Sessions};
use crate::model::api::{ApiError, Reply};
use crate::model::tiers::Tier;
use crate::native::team::Start;
use crate::router::placing::{self, Placed, Wanted};
use crate::session::container::{NONE, Room};
use crate::session::event::Opened;
use crate::session::ground::Ground;
use crate::session::ids::SessionId;
use crate::session::log;
use crate::session::options::{self, Chosen};
use crate::session::reading::{Reading as _, live};

impl Sessions {
    /// Which model a child starts on: the router's to say, by what is on record of such work.
    fn placed(&self, parent: &SessionId, start: &Start) -> Result<Placed, ApiError> {
        options::check_tier(start.tier.as_deref()).map_err(ApiError::invalid)?;
        let wanted = Wanted {
            agent: start.brief.agent(),
            kind: start.brief.kind,
            tier: start.tier.as_deref().and_then(Tier::parse),
            has_check: start
                .item
                .check()
                .is_some_and(|how| how.command().is_some()),
            parent: self.tier_of(parent)?,
        };
        Ok(placing::place_here(&self.home, &wanted))
    }

    /// The tier that a session works at now.
    pub(super) fn tier_of(&self, id: &SessionId) -> Result<Tier, ApiError> {
        let events = log::read(&self.home, id, 0)?;
        let mut chosen = Chosen::default();
        for event in live(&events) {
            chosen.take(event);
        }
        let tier = chosen.tier.as_deref().and_then(Tier::parse);
        Ok(tier.unwrap_or(Tier::T2))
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
            ground: Ground::at(&from.cwd),
            harness: Some(from.harness),
            profile: from.profile,
            tier: Some(placed.tier.clone()),
            room: Room::read(&self.home, &from.id),
            // Never one of its own where the parent has none.
            image: Some(from.image.unwrap_or_else(|| NONE.to_owned())),
            path: from.path,
            set: start.set.into_iter().collect(),
            born: Some((from.id, start.brief, start.item)),
            begun: None,
            title: None,
        })?;
        if let Some(opened) = opened.as_object_mut() {
            opened.insert("placed".to_owned(), json!(placed));
        }
        Ok(opened)
    }
}
