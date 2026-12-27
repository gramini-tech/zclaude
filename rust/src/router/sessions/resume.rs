//! What goes on after the daemon has started again.

use std::sync::Arc;
use std::time::Duration;

use super::Sessions;
use crate::session::ids::SessionId;
use crate::session::log;
use crate::session::reading::{Glance, live};

/// How often it is looked whether a worker of an earlier daemon is still there.
const LOOK_AFTER: Duration = Duration::from_secs(5);
/// After a restart, sessions that were at work this long ago still go on.
const GOES_ON: Duration = Duration::from_hours(7 * 24);

impl Sessions {
    /// Whether a turn is under way or a wake is to come, by the log. A session that broke off
    /// where a person sat is theirs to go on with.
    pub(super) fn has_work(&self, id: &SessionId) -> bool {
        if log::dir_of(&self.home, id).is_ok_and(|dir| log::was_left(&dir)) {
            return false;
        }
        let Ok(events) = log::read(&self.home, id, 0) else {
            return false;
        };
        let glance = Glance::of(live(&events));
        !glance.is_closed() && (!glance.unanswered().is_empty() || !glance.laters().is_empty())
    }

    /// Begin with that, beside whatever else the daemon does.
    pub fn go_on(self: Arc<Self>) {
        tokio::spawn(self.resume());
    }

    /// After the daemon started: sessions that were in the middle of something go on. Workers of
    /// the daemon before this one are still at work; those are looked after until they end.
    pub async fn resume(self: Arc<Self>) {
        let mut others = self.beside(Self::go_on_all).await;
        while !others.is_empty() {
            tokio::time::sleep(LOOK_AFTER).await;
            others = self.beside(|all| all.go_on_after(others)).await;
        }
    }

    /// Have all go on that nobody is at work in, and say which others there are.
    fn go_on_all(self: &Arc<Self>) -> Vec<SessionId> {
        self.tidy();
        let mut others = Vec::new();
        let dirs = std::fs::read_dir(self.home.sessions());
        for dir in dirs.into_iter().flatten().flatten() {
            let recent = std::fs::metadata(dir.path().join("log.jsonl"))
                .and_then(|m| m.modified())
                .is_ok_and(|at| at.elapsed().is_ok_and(|age| age < GOES_ON));
            let Some(id) = dir.file_name().to_str().map(SessionId::from) else {
                continue;
            };
            if log::is_live(&dir.path()) {
                others.push(id);
            } else if recent {
                self.go_on_with(&id);
                self.report(&id);
            }
        }
        others
    }

    /// Have those of `others` go on whose worker has ended, and say which are left.
    fn go_on_after(self: &Arc<Self>, mut others: Vec<SessionId>) -> Vec<SessionId> {
        others.retain(|id| {
            let live = log::dir_of(&self.home, id).is_ok_and(|dir| log::is_live(&dir));
            if !live {
                self.go_on_with(id);
                self.report(id);
            }
            live
        });
        others
    }

    fn go_on_with(self: &Arc<Self>, id: &SessionId) {
        self.has_work(id).then(|| {
            tracing::info!(session = %id, "goes on");
            self.ensure_worker(id, &self.line(id));
        });
    }
}
