//! Where a profile's files live: the default login's directory (`~/.claude`),
//! the directory profiles borrow from, the credential file and the identity file.

use std::path::{Path, PathBuf};

use crate::model::env::Env;
use crate::model::paths::{Home, canonical_config_dir};

/// The default login's directory, `~/.claude`. `CLAUDE_CONFIG_DIR` is ignored on
/// purpose: this names the login plain `claude` uses, and the shell asking may
/// itself be inside a profile session with the variable set.
#[must_use]
pub fn default_login_dir(env: &Env) -> String {
    let home = env.pick("HOME").unwrap_or_default();
    canon(&format!("{home}/.claude"))
}

/// Claude Code's own configuration directory, which profiles borrow from. A
/// `CLAUDE_CONFIG_DIR` inherited from a shell pinned to a profile names that
/// profile, never the setup profiles borrow from, so it is passed over.
#[must_use]
pub fn default_config_dir(home: &Home, env: &Env) -> String {
    let fallback = default_login_dir(env);
    let Some(configured) = env.pick("CLAUDE_CONFIG_DIR") else {
        return fallback;
    };
    let dir = canon(configured);
    let root = profiles_root(home);
    if dir == root || dir.starts_with(&format!("{root}/")) {
        return fallback;
    }
    dir
}

#[must_use]
pub fn profiles_root(home: &Home) -> String {
    canon(&home.root().join("profiles").to_string_lossy())
}

/// Where the credential file lives when no Keychain is available.
#[must_use]
pub fn credential_file_path(canonical_dir: &str) -> PathBuf {
    PathBuf::from(format!("{canonical_dir}/.credentials.json"))
}

/// The config file inside a config directory (`.claude.json`).
#[must_use]
pub fn config_file_in(dir: &str) -> PathBuf {
    Path::new(dir).join(".claude.json")
}

/// The default login's config file, `~/.claude.json`, beside its config directory.
#[must_use]
pub fn config_file_path(env: &Env) -> PathBuf {
    PathBuf::from(env.pick("HOME").unwrap_or_default()).join(".claude.json")
}

/// [`canonical_config_dir`] against the process's working directory (only a relative path needs it).
#[must_use]
pub fn canon(raw: &str) -> String {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/"));
    canonical_config_dir(raw, &cwd).unwrap_or_else(|_| raw.trim_end_matches('/').to_owned())
}
