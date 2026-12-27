//! Removing sessions: the old ones by themselves, and one that a person names.

use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use serde_json::json;

use super::http::off;
use super::{Reply, Sessions, locked};
use crate::model::api::ApiError;
use crate::model::pool::beside;
use crate::session::container::Room;
use crate::session::ids::SessionId;
use crate::session::log;
use crate::session::reading::{Glance, State, live};
use crate::session::retain;

/// Old ones are looked for at most this often.
const TIDY: Duration = Duration::from_hours(6);
/// How long an idle worker has to let go of its session.
const LETS_GO: Duration = Duration::from_secs(10);
const LOOK: Duration = Duration::from_millis(100);

impl Sessions {
    /// Remove what is older than it is kept, off the way of whoever asks.
    pub(super) fn tidy(&self) {
        let mut last = locked(&self.tidied);
        if last.is_some_and(|at| at.elapsed() < TIDY) {
            return;
        }
        *last = Some(Instant::now());
        drop(last);
        let home = self.home.clone();
        beside(move || {
            let began = Instant::now();
            let gone = retain::prune(&home, SystemTime::now());
            tracing::info!(
                sessions = gone.sessions,
                outputs = gone.outputs,
                ms = u64::try_from(began.elapsed().as_millis()).unwrap_or(u64::MAX),
                "old sessions and outputs were removed"
            );
        });
    }

    /// Remove a session and its children: their logs, file versions and outputs. The files of the
    /// project stay as they are.
    pub async fn remove(self: &Arc<Self>, id: &SessionId) -> Reply {
        let (sessions, of) = (Arc::clone(self), id.clone());
        let all = off(move || sessions.with_children(&of)).await?;
        for one in &all {
            self.let_go(one).await?;
        }
        let (home, ids) = (self.home.clone(), all.clone());
        off(move || {
            for id in &ids {
                std::fs::remove_dir_all(log::dir_of(&home, id)?)
                    .map_err(|error| ApiError::internal(error.to_string()))?;
                Room::forget(&home, id);
            }
            Ok(())
        })
        .await?;
        for one in &all {
            locked(&self.live).remove(one);
            (self.changed)(json!({ "kind": "session", "id": one }));
        }
        Ok(json!({ "removed": all }))
    }

    /// The session and the children it started; refused while one of them is at work.
    fn with_children(&self, id: &SessionId) -> Result<Vec<SessionId>, ApiError> {
        let mut all = vec![id.clone()];
        let events = log::read(&self.home, id, 0)?;
        let glance = Glance::of(live(&events));
        let there = |child: &&SessionId| {
            log::dir_of(&self.home, child).is_ok_and(|dir| dir.join(log::LOG).is_file())
        };
        all.extend(glance.children().keys().filter(there).cloned());
        for one in &all {
            let events = log::read(&self.home, one, 0)?;
            let dir = log::dir_of(&self.home, one)?;
            let state = super::now_of(&Glance::of(live(&events)), &dir, log::is_live(&dir)).state;
            if matches!(state, State::Working { .. } | State::Waiting) {
                return Err(ApiError::conflict("The session is at work.")
                    .with_hint(format!("`cdeck sessions stop {id}` ends it first.")));
            }
        }
        Ok(all)
    }

    /// Wait for the session's worker, which has nothing to do, to end.
    async fn let_go(&self, id: &SessionId) -> Result<(), ApiError> {
        let dir = log::dir_of(&self.home, id)?;
        let until = Instant::now() + LETS_GO;
        while log::is_live(&dir) {
            if Instant::now() > until {
                return Err(ApiError::conflict(
                    "The session is open in a window of its own; close that first.",
                ));
            }
            log::want(&self.home, id)?;
            tokio::time::sleep(LOOK).await;
        }
        Ok(())
    }
}
