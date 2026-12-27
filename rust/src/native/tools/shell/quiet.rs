//! Commands that the harness runs for itself.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use super::{Cx, End, Job, STOP_WAIT, excerpt};

/// Run a command for the harness itself, beside whatever else runs: whether it ended with 0 within `limit`, and what it
/// printed. The model hears nothing of it, and nothing is kept of one that failed. It ends when nobody waits for it
/// any more.
pub async fn quietly(run: &str, limit: Duration, cx: &Cx) -> (bool, String) {
    let job = match cx.jobs.start(run, None, true, false, cx).await {
        Ok(job) => job,
        Err(error) => return (false, error.to_string()),
    };
    let mut quiet = Quiet {
        job: Arc::clone(&job),
        cx,
        is_kept: false,
    };
    job.told.store(true, Ordering::SeqCst);
    job.attended(limit, &cx.cancel).await;
    let is_ok = job.end() == Some(End::Exit(0));
    if job.end().is_none() {
        job.stop();
        job.ended(STOP_WAIT).await;
    }
    let pile = job.pile.clone();
    let output = cx.blocking(move |cx| excerpt(&cx.piles, &pile, cx.piles.len(&pile).unwrap_or(0)));
    let output = output.await;
    quiet.is_kept = is_ok;
    (is_ok, output)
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
