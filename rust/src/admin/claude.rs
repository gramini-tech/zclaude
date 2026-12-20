//! Claude Code's path and version for `--version`, `self info` and `self doctor`: the
//! launcher's finder (shims excluded), then `claude --version`.

use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

use crate::model::env::Env;
use crate::model::paths::Home;

/// The first line of `<claude> --version` (`2.1.273 (Claude Code)`), or `None` when it will not say.
#[must_use]
fn version(bin: &std::path::Path) -> Option<String> {
    let ran = crate::model::proc::run(
        Command::new(bin).arg("--version"),
        None,
        Duration::from_secs(5),
    )
    .ok()?;
    ran.ok
        .then(|| ran.stdout.lines().next().map(|l| l.trim().to_owned()))
        .flatten()
}

/// Claude Code's path and version, for the reports that name them: the one place this crate looks it up.
#[must_use]
pub fn claude_code(env: &Env, home: &Home) -> (Option<PathBuf>, Option<String>) {
    let bin = crate::launch::claude_bin::find_claude(env, home);
    let version = bin.as_deref().and_then(version);
    (bin, version)
}
