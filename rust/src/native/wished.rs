//! That the conversation is to be folded up, from when somebody says so until it is done.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wish {
    /// What the summary is to hold; from the session's lead, the summary itself.
    pub keep: String,
    pub is_leads: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Wished(Arc<Mutex<Option<Wish>>>);

impl Wished {
    fn locked(&self) -> MutexGuard<'_, Option<Wish>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn set(&self, wish: Wish) {
        *self.locked() = Some(wish);
    }

    /// What is wished for, which stays so until it is done.
    #[must_use]
    pub fn now(&self) -> Option<Wish> {
        self.locked().clone()
    }

    #[must_use]
    pub fn is_open(&self) -> bool {
        self.locked().is_some()
    }

    pub fn is_done(&self) {
        *self.locked() = None;
    }
}
