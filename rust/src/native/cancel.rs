//! A turn can be stopped at any point: whatever it waits for looks here.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use tokio::sync::Notify;

#[derive(Debug, Clone, Default)]
pub struct Cancel(Arc<Inner>);

#[derive(Debug, Default)]
struct Inner {
    asked: AtomicBool,
    left: AtomicBool,
    told: Notify,
}

impl Cancel {
    pub fn cancel(&self) {
        self.0.asked.store(true, Ordering::SeqCst);
        self.0.told.notify_waiters();
    }

    /// The worker ends and nobody has asked for that: what it was doing stays open for the next one.
    pub fn leave(&self) {
        self.0.left.store(true, Ordering::SeqCst);
        self.cancel();
    }

    /// Goes on only where the worker does: one that ends says nothing more of its work, or that
    /// would read as if the person had stopped it.
    pub async fn unless_left(&self) {
        if self.0.left.load(Ordering::SeqCst) {
            std::future::pending::<()>().await;
        }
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
