//! FOLD: replaced by `launch::claude_bin` (the launch area's `findClaude`); this file is deleted
//! at the fold. Its only user is `ops::claude_code`, so the swap is one call site.
//!
//! Finding Claude Code to report its version in `--version`, `self info` and `self doctor`.

use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

use crate::model::env::Env;
use crate::model::paths::Home;

use crate::admin::layout::bin_dir;
use crate::admin::release::find_on_path;

/// `ZCLAUDE_CLAUDE_BIN`, else `claude` on `PATH` outside zclaude's own shim directory,
/// else `~/.local/bin/claude`.
#[must_use]
fn find(env: &Env, home: &Home) -> Option<PathBuf> {
    if let Some(named) = env.pick("ZCLAUDE_CLAUDE_BIN") {
        return Some(PathBuf::from(named));
    }
    let shims = bin_dir(home);
    let path = env.get("PATH").unwrap_or_default();
    let outside = std::env::split_paths(path)
        .filter(|dir| *dir != shims)
        .collect::<Vec<_>>();
    let joined = std::env::join_paths(outside).ok()?;
    find_on_path("claude", joined.to_str()?).or_else(|| {
        let fallback = PathBuf::from(env.pick("HOME")?).join(".local/bin/claude");
        fallback.is_file().then_some(fallback)
    })
}

/// The first line of `<claude> --version` (`2.1.273 (Claude Code)`), or `None` when it will not say.
#[must_use]
fn version(bin: &std::path::Path) -> Option<String> {
    let ran =
        crate::admin::proc::run(Command::new(bin).arg("--version"), Duration::from_secs(5)).ok()?;
    ran.ok
        .then(|| ran.stdout.lines().next().map(|l| l.trim().to_owned()))
        .flatten()
}

/// Claude Code's path and version, for the reports that name them: the one place this crate looks it up.
#[must_use]
pub fn claude_code(env: &Env, home: &Home) -> (Option<PathBuf>, Option<String>) {
    let bin = find(env, home);
    let version = bin.as_deref().and_then(version);
    (bin, version)
}
