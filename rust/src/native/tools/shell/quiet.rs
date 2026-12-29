//! Commands that the harness runs for itself.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use super::Started;
use super::{Cx, End, Job, STOP_WAIT, excerpt};

/// What came of a command that the harness ran for itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Came {
    Passed,
    Failed,
    /// Its time was over first, so nobody knows whether it passes.
    Unknown,
}

impl Came {
    /// What is said of a command that did not pass, after its name, and what to do about it.
    #[must_use]
    pub const fn words(self) -> (&'static str, &'static str) {
        match self {
            Self::Passed => ("succeeds", ""),
            Self::Failed => ("does not succeed", "Find what broke it."),
            Self::Unknown => (
                "was stopped before its end because it took too long, so whether it succeeds is not known",
                "Make it faster without checking less, or run it yourself with enough `seconds`: a run that passes counts.",
            ),
        }
    }
}

/// Run a command for the harness itself, beside whatever else runs: whether it ended with 0 within `limit`, and what it
/// printed. The model hears nothing of it, and nothing is kept of one that failed. It ends when nobody waits for it
/// any more.
pub async fn quietly(run: &str, limit: Duration, cx: &Cx) -> (Came, String) {
    let job = match cx.jobs.start(run, Started::quiet(), cx).await {
        Ok(job) => job,
        Err(error) => return (Came::Failed, error.to_string()),
    };
    let mut quiet = Quiet {
        job: Arc::clone(&job),
        cx,
        is_kept: false,
    };
    job.told.store(true, Ordering::SeqCst);
    job.attended(limit, &cx.cancel).await;
    let came = match job.end() {
        Some(End::Exit(0)) => Came::Passed,
        Some(_) => Came::Failed,
        None => Came::Unknown,
    };
    if came == Came::Unknown {
        job.stop();
        job.ended(STOP_WAIT).await;
    }
    let pile = job.pile.clone();
    let output = cx.blocking(move |cx| excerpt(&cx.piles, &pile, cx.piles.len(&pile).unwrap_or(0)));
    let output = output.await;
    quiet.is_kept = came == Came::Passed;
    (came, output)
}

/// Stops its command when it goes, and forgets one that did not succeed.
struct Quiet<'a> {
    job: Arc<Job>,
    cx: &'a Cx,
    is_kept: bool,
}

impl Drop for Quiet<'_> {
    fn drop(&mut self) {
        self.job.stop();
        if !self.is_kept {
            self.cx.jobs.forget(&self.job.pile, &self.cx.piles);
        }
    }
}
