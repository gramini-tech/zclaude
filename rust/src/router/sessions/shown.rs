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
        Ok(Alive {
            id: id.clone(),
            at_ms: locked(&self.line(id).sign).at_ms.max(last),
            is_waiting: !glance.out().asks.is_empty(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::env::Env;
    use crate::model::paths::Home;
    use crate::session::event::{Body, Call, Part, Stop};
    use crate::session::log::{Writer, testkit::opened};
    use crate::session::worker::Work;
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
        let began = sessions.sign_of(&id).unwrap().at_ms;
        for is_busy in [false, true] {
            tokio::time::sleep(Duration::from_millis(5)).await;
            let work = Work {
                is_busy,
                ..Work::default()
            };
            let asks = sessions.work(&id, work);
            // Nobody has an order for it.
            assert!(
                tokio::time::timeout(Duration::from_millis(5), asks)
                    .await
                    .is_err()
            );
            let now = sessions.sign_of(&id).unwrap();
            assert_eq!(now.at_ms > began, is_busy);
        }
    }
}
