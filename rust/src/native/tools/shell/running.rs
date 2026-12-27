//! The commands that run in the background, how each ends, and what it finds first on its `PATH`.

use std::ffi::OsString;
use std::path::Path;
use std::sync::{Arc, OnceLock, Weak};
use std::time::Duration;

use tokio::io::{AsyncBufReadExt as _, BufReader};
use tokio::process::Child;

use super::{End, Job, Jobs, Told, locked};
use crate::session::pile::Piles;

/// A pile that grows past this ends its command: a runaway one would fill the disk.
const PILE_MAX: u64 = 2 * 1024 * 1024 * 1024;
/// How often its size is looked at.
const LOOK: Duration = Duration::from_millis(500);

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
            job.end.send_replace(Some(end));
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
