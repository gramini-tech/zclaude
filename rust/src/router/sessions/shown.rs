//! What the daemon shows of a list, and what it tells a lead of its children.

use std::sync::Arc;

use serde_json::json;

use super::Sessions;
use crate::model::api::{ApiError, Reply};
use crate::model::time::now_ms;
use crate::native::team::places::Places;
use crate::router::placing;
use crate::session::event::{Body, Event};
use crate::session::ids::{ItemId, SessionId};
use crate::session::list::{history, saved};
use crate::session::log::{self, LogError};
use crate::session::reading::{Glance, Reading as _, live};
use crate::wire::made::Child;

/// What `at` says for the list as the agent has it before itself.
const READ: &str = "read";

/// The last event that the last answer was given on.
fn read_upto(events: &[&Event]) -> u64 {
    let upto = events.iter().rev().find_map(|event| match &event.body {
        Body::Replied { upto, .. } => Some(*upto),
        _ => None,
    });
    upto.unwrap_or_default()
}

impl Sessions {
    /// `GET sessions/{id}/list`: as it is, as it was at event `at`, or as its agent has `read` it
    /// last; or the life of one item.
    pub fn list(&self, id: &SessionId, item: Option<&str>, at: Option<&str>) -> Reply {
        match (item, at) {
            (Some(item), _) => self.life_of(id, item),
            (None, Some(at)) => self.rows_at(id, at),
            (None, None) => self.rows_of(id),
        }
    }

    fn rows_at(&self, id: &SessionId, at: &str) -> Reply {
        let events = log::read(&self.home, id, 0)?;
        let mut events = live(&events);
        let upto = if at == READ {
            read_upto(&events)
        } else {
            at.parse()
                .map_err(|_| ApiError::invalid("`at` is the number of an event, or `read`."))?
        };
        events.retain(|event| event.seq <= upto);
        let glance = Glance::of(events.iter().copied());
        let at_ms = events.last().map_or(0, |event| event.at_ms);
        Ok(json!({
            "upto": upto,
            "at_work": !glance.unanswered().is_empty(),
            "rows": glance.list().at(at_ms).rows(),
        }))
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
    pub(super) fn alive(self: &Arc<Self>, lead: &SessionId) -> Result<Vec<Child>, ApiError> {
        let list = saved::load(&self.home, lead)?.list;
        let at_work = list.children().iter().filter(|(_, child)| child.at_work);
        let all: Result<Vec<Child>, LogError> = at_work.map(|(id, _)| self.sign_of(id)).collect();
        Ok(all?)
    }

    /// The last sign of life of a child at work; one whose worker has ended goes on.
    fn sign_of(self: &Arc<Self>, id: &SessionId) -> Result<Child, LogError> {
        let is_live = log::is_live(&log::dir_of(&self.home, id)?);
        (!is_live).then(|| self.go_on_with(id));
        let events = log::read(&self.home, id, 0)?;
        let glance = Glance::of(live(&events));
        let last = events.last().map_or(0, |event| event.at_ms);
        Ok(Child {
            session: id.0.clone(),
            at_ms: self.line(id).sign_ms().max(last),
            waits: !glance.out().asks.is_empty(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::env::Env;
    use crate::model::paths::Home;
    use crate::session::event::{Call, Part, Stop};
    use crate::session::log::{Writer, testkit::opened};
    use futures_util::stream;
    use std::time::Duration;

    #[tokio::test]
    async fn a_command_is_a_sign_of_life_only_while_the_worker_says_that_it_runs() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path());
        let mut log = Writer::open(&home, opened("k")).unwrap();
        let build = Call {
            id: "c".into(),
            name: "shell".into(),
            input: json!({"run": "make"}),
        };
        log.append(Body::Replied {
            id: ItemId::fresh(),
            upto: 0,
            parts: vec![Part::Call(build)],
            stop: Stop::Calls,
            request: None,
            kept: None,
            used: None,
        })
        .unwrap();
        let sessions = Arc::new(Sessions::new(
            home,
            Env::from_pairs([]),
            "key".into(),
            Box::new(|_, _| Box::pin(std::future::pending())),
            Box::new(|_| {}),
        ));
        let id: SessionId = "k".into();
        for is_busy in [false, true] {
            let line = sessions.line(&id);
            let _downs = sessions.attend(&id, stream::pending());
            line.is_busy(is_busy);
            let told = sessions.sign_of(&id).unwrap().at_ms;
            tokio::time::sleep(Duration::from_millis(5)).await;
            let now = sessions.sign_of(&id).unwrap().at_ms;
            assert_eq!(now > told, is_busy);
        }
    }
}
