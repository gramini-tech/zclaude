//! The commands that run in the background, how each ends, and what it finds first on its `PATH`.

use std::ffi::OsString;
use std::ops::Range;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};

use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::process::{Child, ChildStdin};
use tokio::sync::{mpsc, watch};

use super::{Jobs, Kind, Told, locked};
use crate::native::tools::Cx;
use crate::session::ids::PileId;
use crate::session::pile::Piles;

/// A pile that grows past this ends its command: a runaway one would fill the disk.
const PILE_MAX: u64 = 2 * 1024 * 1024 * 1024;
/// How often its size is looked at.
const LOOK: Duration = Duration::from_millis(500);

/// How often whoever waits for a line looks.
const SOON: Duration = Duration::from_millis(100);

/// A line that is longer is told in parts.
const LINE_MAX: usize = 64 * 1024;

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
    /// How many wait for it here: they tell how it ended.
    waiting: AtomicU64,
    /// Where the model hears of each line as it comes: how much of the output it has heard of.
    pub(super) heard: Option<AtomicU64>,
    has_screen: bool,
    /// What is typed. Letting go of it ends the command and everything it started.
    hold: Mutex<Option<mpsc::UnboundedSender<Vec<u8>>>>,
    /// Its end, and how long it ran.
    end: watch::Sender<Option<(End, Duration)>>,
}

/// Somebody waits for a command, for as long as this is held.
pub(super) struct Waits<'a>(&'a AtomicU64);

impl Drop for Waits<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Job {
    pub(super) fn waits(&self) -> Waits<'_> {
        self.waiting.fetch_add(1, Ordering::SeqCst);
        Waits(&self.waiting)
    }

    pub(super) fn is_waited_for(&self) -> bool {
        self.waiting.load(Ordering::SeqCst) > 0
    }

    /// One that has just been started.
    pub(super) fn new(
        pile: PileId,
        command: &str,
        (is_fenced, kind): (bool, Kind),
        hold: Option<ChildStdin>,
    ) -> Self {
        Self {
            pile,
            command: command.to_owned(),
            began: Instant::now(),
            is_fenced,
            told: AtomicBool::new(false),
            waiting: AtomicU64::new(0),
            heard: (kind == Kind::Followed).then(AtomicU64::default),
            has_screen: kind == Kind::Screen,
            hold: Mutex::new(hold.map(held)),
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

    /// The part of its output that the model is to hear of now, up to the last whole line while it
    /// runs: from here on it has.
    pub(super) fn unheard(&self, piles: &Piles) -> Option<Range<u64>> {
        let heard = self.heard.as_ref()?;
        let (from, len) = (heard.load(Ordering::SeqCst), piles.len(&self.pile).ok()?);
        let to = if self.end().is_some() {
            len
        } else {
            let from = from.max(len.saturating_sub(LINE_MAX as u64));
            let last = piles.read(&self.pile, from, LINE_MAX).ok()?;
            from + last.iter().rposition(|b| *b == b'\n')? as u64 + 1
        };
        heard.store(to, Ordering::SeqCst);
        (from < to).then_some(from..to)
    }

    /// Until it prints a line that the model is to hear of; for ever where it follows none.
    async fn prints(&self, piles: &Piles) {
        while self.heard.is_none() || !self.has_unheard(piles) {
            tokio::time::sleep(SOON).await;
        }
    }

    fn has_unheard(&self, piles: &Piles) -> bool {
        let heard = self
            .heard
            .as_ref()
            .map(|heard| heard.load(Ordering::SeqCst));
        heard.is_some_and(|heard| piles.len(&self.pile).is_ok_and(|len| len > heard))
    }

    pub(super) const fn has_screen(&self) -> bool {
        self.has_screen
    }

    /// Type something, if it is still there to hear it.
    pub(super) fn hears(&self, keys: Vec<u8>) -> bool {
        let hold = locked(&self.hold);
        self.end().is_none() && hold.as_ref().is_some_and(|to| to.send(keys).is_ok())
    }

    pub fn stop(&self) {
        locked(&self.hold).take();
    }

    /// Until it ends, or `limit` passes.
    pub(super) async fn ended(&self, limit: Duration) {
        let mut end = self.end.subscribe();
        let _ = tokio::time::timeout(limit, end.wait_for(Option::is_some)).await;
    }

    /// Until it ends, `limit` passes, or a line comes of one that is followed. When its turn is
    /// stopped, which may have been before it began, it is ended: whether that was so.
    pub(super) async fn attended(&self, limit: Duration, cx: &Cx) -> bool {
        let (ended, cancel) = (self.ended(limit), &cx.cancel);
        tokio::select! {
            () = ended => {}
            () = self.prints(&cx.piles) => {}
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

/// Hold a command, and hand on to it what is typed, until this is let go of.
fn held(mut to: ChildStdin) -> mpsc::UnboundedSender<Vec<u8>> {
    let (typed, mut keys) = mpsc::unbounded_channel::<Vec<u8>>();
    tokio::spawn(async move {
        while let Some(keys) = keys.recv().await {
            let _ = to.write_all(&keys).await;
        }
    });
    typed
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
        let end = self.end_of(&mut keeper).await;
        if let Some(job) = self.job.upgrade() {
            job.end.send_replace(Some((end, job.began.elapsed())));
        }
        if let Some(ended) = self.ended.get() {
            ended();
        }
        // The keeper stays while something the command left behind runs.
        let _ = keeper.wait().await;
    }

    /// Its end, by the word of its keeper; one that prints too much is ended.
    async fn end_of(&self, keeper: &mut Child) -> End {
        let unknown = || End::Lost("How it ended is not known.".to_owned());
        let Some(said) = keeper.stderr.take() else {
            return unknown();
        };
        let mut lines = BufReader::new(said).lines();
        let mut look = tokio::time::interval(LOOK);
        let looked = || self.looked();
        loop {
            tokio::select! {
                line = lines.next_line() => match line {
                    Ok(Some(line)) => if let Some(end) = said_end(&line) { return end },
                    Ok(None) | Err(_) => return unknown(),
                },
                _ = look.tick() => if let Some(end) = looked() { return end },
            }
        }
    }

    /// Look at how much it has printed: tell who follows it, and end one that prints too much.
    fn looked(&self) -> Option<End> {
        let job = self.job.upgrade()?;
        if job.has_unheard(&self.piles)
            && let Some(told) = self.ended.get()
        {
            told();
        }
        let is_full = self.piles.len(&job.pile).is_ok_and(|len| len > PILE_MAX);
        is_full.then(|| {
            job.stop();
            End::Lost("It was ended: over 2 GB of output.".to_owned())
        })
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
        let job = Job::new("1".into(), "make", (true, Kind::Plain), None);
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
