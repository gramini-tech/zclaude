//! What goes on after the daemon has started again.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use super::Sessions;
use crate::session::ids::SessionId;
use crate::session::log;
use crate::session::reading::{Glance, live};

/// How often it is looked whether a worker of an earlier daemon is still there.
const LOOK_AFTER: Duration = Duration::from_secs(5);
/// After a restart, sessions that were at work this long ago still go on: a wake that comes once a
/// week has then come at least once.
const GOES_ON: Duration = Duration::from_hours(9 * 24);

/// When something was last written in the session's folder `dir`, if that is not long ago.
pub(super) fn changed(dir: &Path) -> Option<SystemTime> {
    let log = std::fs::metadata(dir.join(log::LOG)).ok()?;
    let at = log.modified().ok()?;
    let age = crate::model::time::system()
        .duration_since(at)
        .unwrap_or_default();
    (age < GOES_ON).then_some(at)
}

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
        tokio::spawn(Arc::clone(&self).resume());
        tokio::spawn(self.go_the_rounds());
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

    /// The folder of every session.
    pub(super) fn folders(&self) -> impl Iterator<Item = (SessionId, PathBuf)> + use<> {
        let dirs = std::fs::read_dir(self.home.sessions());
        let dirs = dirs.into_iter().flatten().flatten();
        dirs.filter_map(|dir| Some((SessionId::from(dir.file_name().to_str()?), dir.path())))
    }

    /// Have all go on that nobody is at work in, and say which others there are.
    fn go_on_all(self: &Arc<Self>) -> Vec<SessionId> {
        self.tidy();
        let is_live = |(_, dir): &(SessionId, PathBuf)| log::is_live(dir);
        let (others, left): (Vec<_>, Vec<_>) = self.folders().partition(is_live);
        let recent = left.iter().filter(|(_, dir)| changed(dir).is_some());
        recent.for_each(|(id, _)| {
            self.take_up(id);
        });
        others.into_iter().map(|(id, _)| id).collect()
    }

    /// Have those of `others` go on whose worker has ended, and say which are left.
    fn go_on_after(self: &Arc<Self>, mut others: Vec<SessionId>) -> Vec<SessionId> {
        others.retain(|id| {
            let live = log::dir_of(&self.home, id).is_ok_and(|dir| log::is_live(&dir));
            if !live {
                self.take_up(id);
            }
            live
        });
        others
    }

    /// Have the session go on if it has something to do; whether it has.
    pub(super) fn go_on_with(self: &Arc<Self>, id: &SessionId) -> bool {
        let has_work = self.has_work(id);
        has_work.then(|| {
            tracing::info!(session = %id, "goes on");
            self.ensure_worker(id, &self.line(id));
        });
        has_work
    }

    /// The same where nobody was at work in it, once what it had still to say is passed on.
    pub(super) fn take_up(self: &Arc<Self>, id: &SessionId) -> bool {
        self.report(id);
        self.go_on_with(id)
    }
}
