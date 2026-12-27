//! The commands that run in the background, and what each finds first on its `PATH`.

use std::ffi::OsString;
use std::path::Path;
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
