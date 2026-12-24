//! A turn can be stopped at any point: whatever it waits for looks here.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use tokio::sync::Notify;

#[derive(Debug, Clone, Default)]
pub struct Cancel(Arc<Inner>);

#[derive(Debug, Default)]
struct Inner {
    asked: AtomicBool,
    told: Notify,
}

impl Cancel {
    pub fn cancel(&self) {
        self.0.asked.store(true, Ordering::SeqCst);
        self.0.told.notify_waiters();
    }

    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.0.asked.load(Ordering::SeqCst)
    }

    /// Returns once it is cancelled.
    pub async fn cancelled(&self) {
        loop {
            let told = self.0.told.notified();
            tokio::pin!(told);
            // Listening starts before the look, so a cancel in between is not missed.
            told.as_mut().enable();
            if self.is_cancelled() {
                return;
            }
            told.await;
        }
    }
}

/// Cancels when it goes, for work on another thread that is of no use without its asker.
#[derive(Debug)]
pub struct WhileHeld(pub Cancel);

impl Drop for WhileHeld {
    fn drop(&mut self) {
        self.0.cancel();
    }
}
