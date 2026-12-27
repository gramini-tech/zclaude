//! The commands that run in the background.

use std::sync::Arc;

use super::{Job, Jobs, locked};

impl Jobs {
    /// The commands that still run.
    #[must_use]
    pub fn running(&self) -> Vec<Arc<Job>> {
        let all = locked(&self.all);
        let running = all.values().filter(|job| job.end().is_none());
        running.map(Arc::clone).collect()
    }
}
