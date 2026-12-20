//! Getting a profile's directory ready to launch (profiles/launch.js
//! `prepareLaunch`): shared items linked, `settings.json` synced, and the
//! `--settings` file for what must outrank every settings file.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::model::paths::{Home, canonical_config_dir};
use crate::model::registry::Binding;

use crate::launch::envs::Vars;
use crate::launch::pairs::Pairs;
use crate::launch::settings_sync;
use crate::launch::share::{self, Share};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Provider {
    Anthropic,
    Zai,
}

/// The part of a registry entry a launch needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoginRecord {
    pub name: String,
    pub provider: Provider,
    pub dir: String,
    pub share: Share,
    /// The account the profile is for, when it has been bound to one.
    pub bound: Option<Binding>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Prepared {
    pub config_dir: String,
    pub claude_args: Vec<String>,
    pub occupied: Vec<String>,
    pub adopted: Vec<String>,
    pub kept: Vec<String>,
    pub detached: Vec<String>,
    pub folded: Vec<String>,
    pub settings_error: Option<String>,
    /// The directory had vanished: Claude Code keys credentials by this path, so a new one is signed out.
    pub recreated: bool,
}

/// Claude Code's own configuration directory, which profiles borrow from. A
/// `CLAUDE_CONFIG_DIR` inherited from a shell pinned to a profile names that
/// profile, so it is passed over.
#[must_use]
pub fn default_config_dir(vars: &Vars, home: &Home) -> PathBuf {
    let fallback = PathBuf::from(crate::launch::identity::default_login_dir(vars));
    let configured = vars
        .get("CLAUDE_CONFIG_DIR")
        .map(|v| v.trim())
        .filter(|v| !v.is_empty());
    let Some(configured) = configured else {
        return fallback;
    };
    let cwd = std::env::current_dir().unwrap_or_default();
    let Ok(dir) = canonical_config_dir(configured, &cwd) else {
        return fallback;
    };
    if Path::new(&dir).starts_with(home.root().join("profiles")) {
        fallback
    } else {
        PathBuf::from(dir)
    }
}

/// Bring a profile's directory up to date and return what claude needs.
pub fn prepare_launch(
    record: &LoginRecord,
    vars: &Vars,
    home: &Home,
    inject: Option<&Pairs>,
) -> io::Result<Prepared> {
    let config_dir = PathBuf::from(&record.dir);
    let recreated = !config_dir.exists();
    fs::create_dir_all(&config_dir)?;
    let default_dir = default_config_dir(vars, home);
    let profile_root = config_dir.parent().unwrap_or(&config_dir).to_owned();
    let mut result = Prepared {
        config_dir: record.dir.clone(),
        recreated,
        ..Prepared::default()
    };

    if record.share.config || record.share.history {
        let linked = share::link_shares(&default_dir, &config_dir, record.share)?;
        result.occupied = linked.occupied;
        result.adopted = linked.adopted;
        result.kept = linked.kept;
    }
    if record.share.config {
        let synced = settings_sync::sync_settings(
            &default_dir,
            &config_dir,
            &profile_root,
            record.provider,
        )?;
        result.folded = synced.folded;
        result.settings_error = synced.error;
    }
    // Only what must beat the project's own settings goes on the command line;
    // the shared settings are the profile's user tier, read however it starts.
    if let Some(path) =
        settings_sync::write_inject_settings(&profile_root, inject.unwrap_or(&Pairs::default()))?
    {
        result
            .claude_args
            .extend(["--settings".to_owned(), path.to_string_lossy().into_owned()]);
    }
    result.detached = share::detached_shares(&config_dir, record.share);
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(root: &Path, provider: Provider) -> LoginRecord {
        LoginRecord {
            name: "work".into(),
            provider,
            dir: root
                .join("profiles/work/home")
                .to_string_lossy()
                .into_owned(),
            share: Share {
                config: true,
                history: true,
            },
            bound: None,
        }
    }

    fn vars(home: &Path) -> Vars {
        [("HOME".to_owned(), home.to_string_lossy().into_owned())]
            .into_iter()
            .collect()
    }

    #[test]
    fn prepares_a_missing_directory_and_reports_it_recreated() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path().join(".zclaude"));
        let record = record(home.root(), Provider::Anthropic);
        let inject: Pairs = [("ANTHROPIC_BASE_URL", "http://127.0.0.1:9")]
            .into_iter()
            .collect();
        let prepared = prepare_launch(&record, &vars(dir.path()), &home, Some(&inject)).unwrap();
        assert!(prepared.recreated);
        assert_eq!(
            prepared.claude_args.first().map(String::as_str),
            Some("--settings")
        );
        assert!(Path::new(&record.dir).join("settings.json").exists());
        assert!(
            dir.path().join(".claude/skills").is_dir(),
            "the shared copy is created"
        );
        assert!(
            !prepare_launch(&record, &vars(dir.path()), &home, None)
                .unwrap()
                .recreated
        );
    }

    #[test]
    fn a_profiles_own_config_dir_in_the_environment_is_not_the_default() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path().join(".zclaude"));
        let mut env = vars(dir.path());
        env.insert(
            "CLAUDE_CONFIG_DIR".into(),
            home.root()
                .join("profiles/other/home")
                .to_string_lossy()
                .into_owned(),
        );
        assert_eq!(default_config_dir(&env, &home), dir.path().join(".claude"));
        env.insert(
            "CLAUDE_CONFIG_DIR".into(),
            dir.path().join("elsewhere").to_string_lossy().into_owned(),
        );
        assert_eq!(
            default_config_dir(&env, &home),
            dir.path().join("elsewhere")
        );
    }
}
