//! Folders that a command may write in without a word to the model: temporary ones, and what tools
//! keep for themselves.

use std::path::{Path, PathBuf};

use crate::model::env::Env;
use crate::native::boot::Places;
use crate::native::gate::act::real;

/// What Claude Code keeps in its folder and hooks write to.
const STATE: [&str; 5] = [
    "projects",
    "plans",
    "hooks/state",
    "shell-snapshots",
    "session-env",
];
/// What tools keep for themselves, from the home folder.
const CACHES: [&str; 20] = [
    ".cache",
    ".npm",
    ".bun/install/cache",
    ".yarn",
    ".config/configstore",
    ".local/share/pnpm",
    ".local/share/uv",
    ".local/state",
    ".cargo/registry",
    ".cargo/git",
    ".cargo/.package-cache",
    ".cargo/.package-cache-mutate",
    ".cargo/.global-cache",
    "go/pkg",
    ".gradle",
    ".m2",
    ".ssh/known_hosts",
    "Library/Caches",
    "Library/pnpm",
    "Library/Developer/Xcode/DerivedData",
];

/// Variables by which the person says where a tool keeps what it can fetch or build again.
const NAMED_CACHES: [&str; 10] = [
    "XDG_CACHE_HOME",
    "UV_CACHE_DIR",
    "PIP_CACHE_DIR",
    "npm_config_cache",
    "YARN_CACHE_FOLDER",
    "GOCACHE",
    "GOMODCACHE",
    "CARGO_TARGET_DIR",
    "CCACHE_DIR",
    "SCCACHE_DIR",
];

pub(super) fn temporary() -> Vec<PathBuf> {
    let mut all = vec![std::env::temp_dir()];
    if cfg!(unix) {
        all.extend(["/tmp", "/var/tmp", "/dev"].map(PathBuf::from));
    }
    if cfg!(target_os = "linux") {
        // A program names its threads there, and CUDA does not start where it cannot. The system
        // itself keeps what is there of others and of the kernel.
        all.push("/proc".into());
    }
    if cfg!(target_os = "macos") {
        all.push("/private/var/folders".into());
    }
    all
}

/// All of them; `kept` are the person's folder and cdeck's own.
pub fn quiet(places: &Places, env: &Env, kept: [&Path; 2]) -> Vec<PathBuf> {
    let state = STATE.iter().map(|name| places.config.join(name));
    let caches = CACHES.iter().map(|name| kept[0].join(name));
    let own = temporary().into_iter().chain(state).chain(caches);
    own.chain(named_caches(env, &kept)).collect()
}

/// The caches that the person's variables name. One that would open all of a folder in `kept` is
/// not a cache.
pub fn named_caches(env: &Env, kept: &[&Path]) -> Vec<PathBuf> {
    let named = NAMED_CACHES.iter().filter_map(|name| env.get(name));
    let named = named.map(PathBuf::from).filter(|p| p.is_absolute());
    named
        .filter(|path| !kept.iter().any(|kept| real(kept).starts_with(real(path))))
        .collect()
}
