//! Watching the synced set, so a local change reaches the vault about two seconds after the
//! last edit instead of at the next tick. `sync watch` owns the vault's writes (one writer),
//! so the watcher lives in that job; the daemon's own watcher only propagates settings
//! between profiles and never touches the vault.
//!
//! Events outside the synced set are dropped at once: a session writing its transcript under
//! `projects/<slug>/` every few seconds must not keep a round waiting for quiet.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use notify::{RecursiveMode, Watcher as _};

use super::paths;
use crate::model::env::Env;

/// How long after the last change a round runs.
pub const QUIET_MS: i64 = 2000;

/// Whether an event at `path` (under the Claude directory) concerns the synced set.
#[must_use]
pub fn interesting(root: &Path, path: &Path) -> bool {
    let Ok(relative) = path.strip_prefix(root) else {
        return false;
    };
    let Some(relative) = relative.to_str() else {
        return false;
    };
    if relative.is_empty() {
        return true;
    }
    if paths::synced(relative) || relative == "settings.json" {
        return true;
    }
    // A directory of the synced set: a tree, or a memory directory's parent (a new slug).
    let parts: Vec<&str> = relative.split('/').collect();
    if parts
        .iter()
        .any(|p| *p == ".trash" || p.contains(paths::CONFLICT_MARK))
    {
        return false;
    }
    let trees = [
        "agents",
        "commands",
        "rules",
        "output-styles",
        "workflows",
        "themes",
        "hooks",
        "skills",
    ];
    match parts.as_slice() {
        ["projects"] => true,
        ["projects", slug] | ["projects", slug, "memory", ..] => !paths::is_scratch_workspace(slug),
        ["skills", ..] => !parts.contains(&"synced"),
        [tree, ..] if trees.contains(tree) => true,
        _ => false,
    }
}

/// The watcher of one `sync watch` run.
pub struct Watcher {
    last_change: Arc<AtomicI64>,
    /// Keeps the platform watcher alive: it stops when dropped.
    _keep: Option<notify::RecommendedWatcher>,
    _thread: Option<std::thread::JoinHandle<()>>,
}

impl Watcher {
    /// Start watching the Claude directory; `None` when the platform gives no watcher (the
    /// 30 s tick still carries every change).
    #[must_use]
    pub fn start(env: &Env) -> Option<Self> {
        let root = paths::claude_dir(env);
        if !root.is_dir() {
            return None;
        }
        let last_change = Arc::new(AtomicI64::new(0));
        let (tx, rx) = mpsc::channel();
        let mut watcher = notify::recommended_watcher(tx).ok()?;
        watcher.watch(&root, RecursiveMode::Recursive).ok()?;
        let seen = Arc::clone(&last_change);
        let root: PathBuf = root;
        let thread = std::thread::Builder::new()
            .name("sync-config-watch".into())
            .spawn(move || {
                for event in rx.into_iter().flatten() {
                    if event.paths.iter().any(|p| interesting(&root, p)) {
                        seen.store(crate::model::time::now_ms(), Ordering::Relaxed);
                    }
                }
            })
            .ok()?;
        Some(Self {
            last_change,
            _keep: Some(watcher),
            _thread: Some(thread),
        })
    }

    /// Whether a change was seen and quiet has lasted [`QUIET_MS`].
    #[must_use]
    pub fn due(&self, now: i64) -> bool {
        let last = self.last_change.load(Ordering::Relaxed);
        last > 0 && now - last >= QUIET_MS
    }

    /// The round ran; nothing is pending until the next change.
    pub fn done(&self) {
        self.last_change.store(0, Ordering::Relaxed);
    }
}

/// How long the watch loop sleeps between looking at the watcher.
pub const SLICE: Duration = Duration::from_millis(250);
