//! Between two steps everything is in the log, so that another process can go on from there. This
//! is how the one at work is asked to stand still at such a point.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use tokio::sync::watch;

use super::cancel::Cancel;

#[derive(Debug, Clone)]
pub struct Pause(Arc<Inner>);

#[derive(Debug)]
struct Inner {
    wanted: watch::Sender<bool>,
    stands: AtomicBool,
}

impl Default for Pause {
    fn default() -> Self {
        Self(Arc::new(Inner {
            wanted: watch::Sender::new(false),
            stands: AtomicBool::new(false),
        }))
    }
}

/// The work stands still for as long as this is held.
#[derive(Debug)]
pub struct Rest<'a>(&'a AtomicBool);

impl Drop for Rest<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

impl Pause {
    /// Have the work stand still before its next step, or go on; whether it stands still.
    pub fn asks(&self, wanted: bool) -> bool {
        self.0.wanted.send_replace(wanted);
        self.0.stands.load(Ordering::SeqCst)
    }

    /// The work waits for something that is in the log.
    #[must_use]
    pub fn rests(&self) -> Rest<'_> {
        self.0.stands.store(true, Ordering::SeqCst);
        Rest(&self.0.stands)
    }

    /// Before a step: goes on at once, unless the work is to stand still.
    pub async fn passes(&self, cancel: &Cancel) {
        let mut wanted = self.0.wanted.subscribe();
        if !*wanted.borrow_and_update() {
            return;
        }
        let rest = self.rests();
        let goes_on = async { drop(wanted.wait_for(|wanted| !wanted).await) };
        tokio::select! {
            () = goes_on => {}
            () = cancel.cancelled() => {}
        }
        cancel.unless_left().await;
        drop(rest);
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[tokio::test]
    async fn work_stands_still_between_two_steps_until_it_may_go_on_or_is_stopped() {
        let (pause, cancel) = (Pause::default(), Cancel::default());
        pause.passes(&cancel).await;
        assert!(!pause.asks(true), "it is in the middle of a step");
        let (at_work, stop) = (pause.clone(), cancel.clone());
        let work = tokio::spawn(async move { at_work.passes(&stop).await });
        while !pause.asks(true) {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        assert!(!work.is_finished());
        pause.asks(false);
        work.await.unwrap();
        assert!(!pause.asks(true));
        cancel.cancel();
        pause.passes(&cancel).await;
        assert!(!pause.asks(true));
    }
}
