//! Where a profile's files live: the default login's directory (`~/.claude`),
//! the directory profiles borrow from, the credential file and the identity file.

use std::path::{Path, PathBuf};

use crate::model::env::Env;
use crate::model::paths::{Home, canonical_config_dir};
use crate::model::registry::{Profile, Registry};
use crate::model::spelling::resolved;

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
/// profile, never the setup profiles borrow from, so it is passed over. A profile is known
/// by its record too: one from before the rename is recorded under the old folder's name,
/// and taking it for the shared setup would link it to itself.
#[must_use]
pub fn default_config_dir(home: &Home, env: &Env) -> String {
    let fallback = default_login_dir(env);
    let Some(configured) = env.pick("CLAUDE_CONFIG_DIR") else {
        return fallback;
    };
    let dir = canon(configured);
    if Path::new(&dir).starts_with(profiles_root(home)) || is_a_profile(home, &dir) {
        return fallback;
    }
    dir
}

/// Whether `dir` is where a profile of this home has its files, under whatever name it is reached.
fn is_a_profile(home: &Home, dir: &str) -> bool {
    let dir = resolved(Path::new(dir));
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/"));
    dir.starts_with(resolved(&home.root().join("profiles")))
        || Registry::read(&home.registry(), &cwd)
            .0
            .profiles
            .iter()
            .filter_map(Profile::dir)
            .any(|recorded| resolved(Path::new(recorded)) == dir)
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::accounts::test_support::Scratch;

    /// The shared setup as a `cdeck` sees it that was started with `CLAUDE_CONFIG_DIR=dir`.
    fn shared_from(scratch: &Scratch, dir: &Path) -> String {
        let env = Env::from_pairs([
            ("HOME", scratch.path("home").to_str().unwrap()),
            ("CLAUDE_CONFIG_DIR", dir.to_str().unwrap()),
        ]);
        default_config_dir(&scratch.home, &env)
    }

    #[test]
    fn a_recorded_profile_outside_the_profiles_folder_is_not_the_shared_setup() {
        let scratch = Scratch::new();
        let kept = scratch.path("elsewhere/work/home");
        std::fs::create_dir_all(&kept).unwrap();
        std::fs::create_dir_all(scratch.home.root()).unwrap();
        assert_eq!(shared_from(&scratch, &kept), canon(kept.to_str().unwrap()));

        let record = serde_json::json!({"version": 2, "profiles": {"work": {
            "name": "work", "provider": "anthropic", "createdAt": "2026-12-19T11:22:58.147Z",
            "login": {"dir": canon(kept.to_str().unwrap())}}}});
        std::fs::write(scratch.home.registry(), record.to_string()).unwrap();
        assert_eq!(shared_from(&scratch, &kept), canon(&scratch.default_dir()));
    }

    #[cfg(unix)]
    #[test]
    fn a_profile_reached_by_the_old_folder_name_is_not_the_shared_setup() {
        let scratch = Scratch::new();
        std::fs::create_dir_all(scratch.home.root().join("profiles/work/home")).unwrap();
        std::os::unix::fs::symlink(scratch.home.root(), scratch.path("before")).unwrap();
        assert_eq!(
            shared_from(&scratch, &scratch.path("before/profiles/work/home")),
            canon(&scratch.default_dir())
        );
    }
}
