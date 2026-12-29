//! That the person wants the conversation folded up, from when they say so until it is done.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

#[derive(Debug, Clone, Default)]
pub struct Wished(Arc<Mutex<Option<String>>>);

impl Wished {
    fn locked(&self) -> MutexGuard<'_, Option<String>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// They want it, and `keep` in the summary.
    pub fn set(&self, keep: &str) {
        *self.locked() = Some(keep.to_owned());
    }

    /// What the summary is to hold, while they wait for it.
    #[must_use]
    pub fn keep(&self) -> Option<String> {
        self.locked().clone()
    }

    #[must_use]
    pub fn is_open(&self) -> bool {
        self.locked().is_some()
    }

    /// What the summary is to hold, where they want one; it is done from here on.
    #[must_use]
    pub fn take(&self) -> Option<String> {
        self.locked().take()
    }
}
