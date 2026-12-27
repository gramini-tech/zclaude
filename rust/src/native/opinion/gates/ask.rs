//! What a gate asks: of git, and of the settings in the project's `.cdeck` folder.

use std::path::Path;
use std::process::Command;
use std::time::Duration;

use crate::native::boot::project;

/// How long a question to git may take.
const GIT_LIMIT: Duration = Duration::from_secs(2);

/// What git answers about the repository at `at`; `None` when it says no.
pub(super) fn ask_git(at: &Path, args: &[&str]) -> Option<String> {
    let mut command = Command::new("git");
    command
        .args(["--no-optional-locks", "-C"])
        .arg(at)
        .args(args);
    let out = crate::model::proc::output(&mut command, GIT_LIMIT).ok()??;
    Some(String::from_utf8_lossy(&out).into_owned())
}

/// A file of the project's `.cdeck` folder; empty when there is none.
pub(super) fn settings(root: &Path, name: &str) -> String {
    std::fs::read_to_string(root.join(".cdeck").join(name)).unwrap_or_default()
}

/// Whether a switch before the first table is on.
pub(super) fn is_true(settings: &str, name: &str) -> bool {
    let top = project::table(settings, None).unwrap_or_default();
    top.iter()
        .any(|(key, value)| key == name && value == "true")
}
