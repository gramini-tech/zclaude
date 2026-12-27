//! The commands that run in the background, how each ends, and what it finds first on its `PATH`.

use std::ffi::OsString;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};

use tokio::io::{AsyncBufReadExt as _, BufReader};
use tokio::process::{Child, ChildStdin};
use tokio::sync::watch;

use super::{Jobs, Told, locked};
use crate::native::cancel::Cancel;
use crate::session::ids::PileId;
use crate::session::pile::Piles;

/// A pile that grows past this ends its command: a runaway one would fill the disk.
const PILE_MAX: u64 = 2 * 1024 * 1024 * 1024;
/// How often its size is looked at.
const LOOK: Duration = Duration::from_millis(500);

/// A command that took this long is said to have.
const LONG: Duration = Duration::from_secs(10);
/// How long a stopped command gets before the call returns without it.
pub(super) const STOP_WAIT: Duration = Duration::from_secs(4);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum End {
    Exit(i32),
    /// Its end was not seen.
    Lost(String),
}

#[derive(Debug)]
pub struct Job {
    pub pile: PileId,
    pub command: String,
    pub began: Instant,
    pub(super) is_fenced: bool,
    /// Whether the model has been told how it ended.
    pub(super) told: AtomicBool,
    /// Closing it ends the command and everything it started.
    hold: Mutex<Option<ChildStdin>>,
    /// Its end, and how long it ran.
    end: watch::Sender<Option<(End, Duration)>>,
}

impl Job {
    /// One that has just been started.
    pub(super) fn new(
        pile: PileId,
        command: &str,
        is_fenced: bool,
        hold: Option<ChildStdin>,
    ) -> Self {
        Self {
            pile,
            command: command.to_owned(),
            began: Instant::now(),
            is_fenced,
            told: AtomicBool::new(false),
            hold: Mutex::new(hold),
            end: watch::Sender::new(None),
        }
    }

    #[must_use]
    pub fn end(&self) -> Option<End> {
        self.end.borrow().as_ref().map(|(end, _)| end.clone())
    }

    /// How long it took, where that was long: what is slow is planned around.
    pub(super) fn long(&self) -> Option<String> {
        let (_, took) = (*self.end.borrow()).clone()?;
        (took >= LONG).then(|| format!("It took {} s.", took.as_secs()))
    }

    pub fn stop(&self) {
        locked(&self.hold).take();
    }

    /// Until it ends, or `limit` passes.
    pub(super) async fn ended(&self, limit: Duration) {
        let mut end = self.end.subscribe();
        let _ = tokio::time::timeout(limit, end.wait_for(Option::is_some)).await;
    }

    /// Until it ends, or `limit` passes. When its turn is stopped, which may have been before it
    /// began, it is ended: whether that was so.
    pub(super) async fn attended(&self, limit: Duration, cancel: &Cancel) -> bool {
        let ended = self.ended(limit);
        tokio::select! {
            () = ended => {}
            () = cancel.cancelled() => {}
        }
        let is_stopped = cancel.is_cancelled() && self.end().is_none();
        if is_stopped {
            self.stop();
            self.ended(STOP_WAIT).await;
        }
        is_stopped
    }
}

impl Jobs {
    /// The commands that still run.
    #[must_use]
    pub fn running(&self) -> Vec<Arc<Job>> {
        let all = locked(&self.all);
        let running = all.values().filter(|job| job.end().is_none());
        running.map(Arc::clone).collect()
    }
}

/// What a command's task has of it: the command itself may be forgotten meanwhile.
pub(super) struct Heard {
    pub job: Weak<Job>,
    pub piles: Piles,
    pub ended: Arc<OnceLock<Told>>,
}

impl Heard {
    /// Hear a command out through its keeper, and tell of its end.
    pub(super) async fn out(self, mut keeper: Child) {
        let end = end_of(&mut keeper, &self.job, &self.piles).await;
        if let Some(job) = self.job.upgrade() {
            job.end.send_replace(Some((end, job.began.elapsed())));
        }
        if let Some(ended) = self.ended.get() {
            ended();
        }
        // The keeper stays while something the command left behind runs.
        let _ = keeper.wait().await;
    }
}

/// The end of `job`, by the word of its keeper; one that prints too much is ended.
async fn end_of(keeper: &mut Child, job: &Weak<Job>, piles: &Piles) -> End {
    let unknown = || End::Lost("How it ended is not known.".to_owned());
    let Some(said) = keeper.stderr.take() else {
        return unknown();
    };
    let mut lines = BufReader::new(said).lines();
    let mut look = tokio::time::interval(LOOK);
    loop {
        tokio::select! {
            line = lines.next_line() => match line {
                Ok(Some(line)) => if let Some(end) = said_end(&line) { return end },
                Ok(None) | Err(_) => return unknown(),
            },
            _ = look.tick() => {
                let Some(job) = job.upgrade() else { continue };
                if piles.len(&job.pile).is_ok_and(|len| len > PILE_MAX) {
                    job.stop();
                    return End::Lost("It was ended: over 2 GB of output.".to_owned());
                }
            }
        }
    }
}

/// What a line of the keeper's says of the end, if it does.
fn said_end(line: &str) -> Option<End> {
    match line.split_once(' ')? {
        ("exit", code) => Some(End::Exit(code.trim().parse().unwrap_or(-1))),
        ("failed", why) => Some(End::Lost(format!("It did not start: {why}"))),
        _ => None,
    }
}

/// The `PATH` of a command, the one in `env` or this process's, with `folder` first.
pub(super) fn path_with(
    folder: &Path,
    env: Option<&Vec<(OsString, OsString)>>,
) -> Option<OsString> {
    let own = std::env::var_os("PATH");
    let theirs = match env {
        Some(env) => env
            .iter()
            .rev()
            .find(|(name, _)| name == "PATH")
            .map(|(_, path)| path),
        None => own.as_ref(),
    };
    let theirs = theirs.map(std::env::split_paths).into_iter().flatten();
    std::env::join_paths(std::iter::once(folder.to_owned()).chain(theirs)).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_took_long_says_so_and_what_did_not_says_nothing() {
        let job = Job::new("1".into(), "make", true, None);
        let after = |took: Duration| {
            job.end.send_replace(Some((End::Exit(0), took)));
            job.long()
        };
        assert_eq!(job.long(), None, "it still runs");
        assert_eq!(after(LONG / 2), None);
        let said = after(LONG * 2).unwrap();
        assert_eq!(said, format!("It took {} s.", LONG.as_secs() * 2));
    }
}
