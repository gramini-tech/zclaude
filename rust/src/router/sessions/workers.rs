//! The workers of the sessions: each is started, looked after until it ends, and started again
//! while its session has something left to do.

use std::io;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::future::BoxFuture;
use serde_json::json;

use super::line::Starts;
use super::{Line, Sessions, Spawn, locked};
use crate::harness::Place;
use crate::model::pool::blocking;
use crate::session::event::{Fault, TurnEnd};
use crate::session::ids::SessionId;
use crate::session::journal::Journal;
use crate::session::list::Failure;
use crate::session::worker::{Dial, dialled};

/// How soon it is looked whether the next one may start, and how rarely while nobody may.
const SOON: Duration = Duration::from_millis(50);
const AT_THE_DOOR: Duration = Duration::from_secs(1);
/// Starts in a row that added nothing to the log before a session is given up.
const STARTS: u32 = 3;
/// A child has answered: it is kept a moment, for a word that corrects it.
const CHILD_IDLE_MS: u64 = 30_000;

impl Sessions {
    /// Do what reads logs and files beside whoever serves.
    pub(super) async fn beside<R: Send + 'static>(
        self: &Arc<Self>,
        work: impl FnOnce(&Arc<Self>) -> R + Send + 'static,
    ) -> R {
        let sessions = Arc::clone(self);
        blocking(move || work(&sessions)).await
    }

    /// Have a worker for the session, or its place among those that wait for one.
    pub(super) async fn want_worker(self: &Arc<Self>, id: &SessionId, line: &Arc<Line>) {
        let (id, line) = (id.clone(), Arc::clone(line));
        self.beside(move |all| all.ensure_worker(&id, &line)).await;
    }

    /// Start a worker; one that got nowhere three times is given up.
    pub(super) fn start(
        self: &Arc<Self>,
        id: &SessionId,
        line: &Arc<Line>,
        starts: &mut Starts,
        dir: &Path,
    ) {
        let size = std::fs::metadata(dir.join("log.jsonl")).map_or(0, |m| m.len());
        starts.in_a_row = if starts.size == size {
            starts.in_a_row + 1
        } else {
            1
        };
        starts.size = size;
        if starts.in_a_row > STARTS {
            self.give_up(id, line);
            return;
        }
        starts.running = true;
        starts.began = Some(Instant::now());
        locked(&line.told).0.clear();
        tokio::spawn(Arc::clone(self).run_out(id.clone(), Arc::clone(line)));
    }

    /// Run a worker to its end, and again while the session has something left to do.
    fn run_out(self: Arc<Self>, id: SessionId, line: Arc<Line>) -> BoxFuture<'static, ()> {
        Box::pin(async move {
            let dial = Dial {
                daemon: String::new(),
                socket: None,
                ticket: self.ticket(&id),
                place: Place::Headless,
                idle_ms: self.is_child(&id).then_some(CHILD_IDLE_MS),
            };
            let ended = (self.spawn)(id.clone(), dial).await;
            self.beside(move |all| all.mind(&id, &line, &ended)).await;
        })
    }

    /// Look after a session whose worker has ended, as `ended` says.
    fn mind(self: &Arc<Self>, id: &SessionId, line: &Arc<Line>, ended: &io::Result<()>) {
        let _ = ended.as_ref().inspect_err(
            |error| tracing::error!(session = %id, %error, "a worker did not end well"),
        );
        locked(&line.starts).running = false;
        line.grew.send_modify(|_| {});
        self.written.add(id);
        (self.changed)(json!({ "kind": "session", "id": id }));
        let waits = !locked(&line.queue).is_empty();
        let goes_on = waits || self.has_work(id);
        goes_on.then(|| self.ensure_worker(id, line));
        // Whatever it did not say itself while it was there.
        self.report(id);
    }

    /// Let in whoever is next, until nobody waits.
    pub(super) async fn stay_at_the_door(self: Arc<Self>) {
        let mut pause = SOON;
        loop {
            tokio::time::sleep(pause).await;
            pause = match self.beside(Self::mind_the_door).await {
                None => return,
                Some(true) => SOON,
                Some(false) => (pause * 2).min(AT_THE_DOOR),
            };
        }
    }

    /// Nothing starts for this session: say so in its log, and to whoever waits.
    fn give_up(&self, id: &SessionId, line: &Line) {
        tracing::error!(session = %id, "three workers in a row got nowhere");
        if let Ok(journal) = Journal::resume(&self.home, id) {
            let fault =
                Fault::new("The session's process ended three times without getting anywhere.")
                    .with_next("`cdeck router status` names the log that says why.");
            // Where nothing was begun there is nothing to say of the list.
            let _ = journal.fail(Failure::Crashed);
            let _ = journal.end(None, TurnEnd::Failed(fault));
        }
        // Whoever waits hears of it now, and finds in the log why.
        locked(&line.queue).clear();
        line.grew.send_modify(|_| {});
    }
}

/// How the daemon starts a worker: this program again, in a process group of its own, so that
/// the end of the daemon is not its end.
pub fn spawn_worker(daemon: String, program: std::path::PathBuf) -> Box<Spawn> {
    Box::new(move |id, dial| {
        let mut command = std::process::Command::new(&program);
        command.args(["session", id.as_str()]);
        crate::native::keep::group::own(&mut command);
        let dial = Dial {
            daemon: daemon.clone(),
            ..dial
        };
        Box::pin(async move { dialled(command, &dial).await })
    })
}

#[cfg(test)]
#[path = "workers_tests.rs"]
mod tests;
