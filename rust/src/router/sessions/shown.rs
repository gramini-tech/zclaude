//! What the daemon shows of a list, and what it tells a lead of its children.

use std::sync::Arc;

use serde_json::json;

use super::{Sessions, locked};
use crate::model::api::{ApiError, Reply};
use crate::model::time::now_ms;
use crate::native::team::places::{Alive, Places};
use crate::router::placing;
use crate::session::ids::{ItemId, SessionId};
use crate::session::list::{history, saved};
use crate::session::log::{self, LogError};
use crate::session::reading::{Glance, Reading as _, live};

impl Sessions {
    /// The list of a session in order, or what happened to one item of it.
    pub fn list(&self, id: &SessionId, item: Option<&str>) -> Reply {
        match item {
            Some(item) => self.life_of(id, item),
            None => self.rows_of(id),
        }
    }

    fn life_of(&self, id: &SessionId, item: &str) -> Reply {
        let events = log::read(&self.home, id, 0)?;
        let steps = history(&live(&events), &ItemId::from(item));
        Ok(json!({ "item": item, "steps": steps }))
    }

    fn rows_of(&self, id: &SessionId) -> Reply {
        let saved = saved::load(&self.home, id)?;
        let now = now_ms().unsigned_abs();
        Ok(json!({
            "upto": saved.upto,
            "at_work": !saved.said.is_empty(),
            "rows": saved.list.at(now).rows(),
        }))
    }

    /// Where work of each kind goes that this session gives to a child.
    pub(super) fn places(&self, lead: &SessionId) -> Result<Places, ApiError> {
        Ok(placing::places(&self.home, self.tier_of(lead)?))
    }

    /// The children at work of `lead`, each with its last sign of life.
    pub(super) fn alive(self: &Arc<Self>, lead: &SessionId) -> Result<Vec<Alive>, ApiError> {
        let list = saved::load(&self.home, lead)?.list;
        let at_work = list.children().iter().filter(|(_, child)| child.at_work);
        let all: Result<Vec<Alive>, LogError> = at_work.map(|(id, _)| self.sign_of(id)).collect();
        Ok(all?)
    }

    /// The last sign of life of a child at work; one whose worker has ended goes on.
    fn sign_of(self: &Arc<Self>, id: &SessionId) -> Result<Alive, LogError> {
        let is_live = log::is_live(&log::dir_of(&self.home, id)?);
        (!is_live).then(|| self.go_on_with(id));
        let events = log::read(&self.home, id, 0)?;
        let glance = Glance::of(live(&events));
        let last = events.last().map_or(0, |event| event.at_ms);
        let has_none = [glance.running().is_empty(), glance.out().asks.is_empty()];
        Ok(Alive {
            id: id.clone(),
            at_ms: locked(&self.line(id).sign).at_ms.max(last),
            is_busy: has_none.contains(&false),
        })
    }
}
