//! Claude Code's own settings files, read only (claude-settings.js): cdeck
//! never writes into them, it only needs to know when an `env` block there
//! would outrank the environment it is about to set. Claude Code applies its
//! tiers in order (user, project, local, managed) and each tier's `env` block
//! wins over the process environment.

use std::path::{Path, PathBuf};

use crate::model::cli::mask;
use serde_json::{Map, Value};

use crate::launch::envs::Vars;

/// Variables cdeck sets for a session which a settings `env` block could override.
const SESSION_KEYS: [&str; 9] = [
    "ANTHROPIC_BASE_URL",
    "ANTHROPIC_AUTH_TOKEN",
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_MODEL",
    "ANTHROPIC_DEFAULT_OPUS_MODEL",
    "ANTHROPIC_DEFAULT_SONNET_MODEL",
    "ANTHROPIC_DEFAULT_HAIKU_MODEL",
    "CLAUDE_CODE_SUBAGENT_MODEL",
    "CLAUDE_CONFIG_DIR",
];

/// Aliases resolve through the `ANTHROPIC_DEFAULT_*` values cdeck sets, so they are not a conflict.
const ALIAS_MODELS: [&str; 3] = ["opus", "sonnet", "haiku"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tier {
    User,
    Project,
    Local,
    Managed,
}

impl Tier {
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Project => "project",
            Self::Local => "local",
            Self::Managed => "managed",
        }
    }
}

/// A settings file that exists, with its `env` block.
#[derive(Debug, Clone)]
pub struct SettingsTier {
    pub tier: Tier,
    pub path: PathBuf,
    pub env: Map<String, Value>,
    /// The file as it stands, its `env` block among the rest.
    pub whole: Value,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conflict {
    pub key: &'static str,
    pub theirs: String,
    pub ours: String,
}

/// One file that would override the session, with its conflicting keys.
#[derive(Debug, Clone)]
pub struct Found {
    pub tier: Tier,
    pub path: PathBuf,
    pub conflicts: Vec<Conflict>,
}

/// The directory Claude Code would read for this environment.
fn config_dir(vars: &Vars) -> PathBuf {
    match vars
        .get("CLAUDE_CONFIG_DIR")
        .map(|v| v.trim())
        .filter(|v| !v.is_empty())
    {
        Some(dir) => PathBuf::from(dir),
        None => vars
            .get("HOME")
            .filter(|h| !h.is_empty())
            .map(PathBuf::from)
            .or_else(crate::model::paths::real_home)
            .unwrap_or_default()
            .join(".claude"),
    }
}

fn managed_paths() -> Vec<PathBuf> {
    if cfg!(target_os = "macos") {
        vec![PathBuf::from(
            "/Library/Application Support/ClaudeCode/managed-settings.json",
        )]
    } else {
        vec![PathBuf::from("/etc/claude-code/managed-settings.json")]
    }
}

/// Every settings file that applies to a session, lowest precedence first.
fn tier_paths(vars: &Vars, cwd: &Path) -> Vec<(Tier, PathBuf)> {
    let mut paths = vec![
        (Tier::User, config_dir(vars).join("settings.json")),
        (Tier::Project, cwd.join(".claude").join("settings.json")),
        (Tier::Local, cwd.join(".claude").join("settings.local.json")),
    ];
    paths.extend(managed_paths().into_iter().map(|p| (Tier::Managed, p)));
    paths
}

/// Every tier that exists and parses, with its env block (a broken file reads as absent).
#[must_use]
pub fn settings_tiers(vars: &Vars, cwd: &Path) -> Vec<SettingsTier> {
    tier_paths(vars, cwd)
        .into_iter()
        .filter_map(|(tier, path)| {
            let parsed: Value = serde_json::from_str(&std::fs::read_to_string(&path).ok()?).ok()?;
            let env = parsed
                .get("env")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            Some(SettingsTier {
                tier,
                path,
                env,
                whole: parsed,
            })
        })
        .collect()
}

/// A JSON value as JavaScript's `String(value)` spells it.
fn js_string(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Null => "null".to_owned(),
        other => other.to_string(),
    }
}

/// Which keys of one env block would override this session. `outranked` names
/// keys this launch writes into its own `--settings` tier, which beats every
/// tier read here; without it turning the router on would report a conflict on
/// every launch, and people silence a nagging check for good.
#[must_use]
pub fn conflicts_in(block: &Map<String, Value>, child: &Vars, outranked: &[&str]) -> Vec<Conflict> {
    let mut found = Vec::new();
    for key in SESSION_KEYS {
        let Some(value) = block.get(key) else {
            continue;
        };
        if outranked.contains(&key) {
            continue;
        }
        let theirs = js_string(value);
        if key == "ANTHROPIC_API_KEY" {
            found.push(Conflict {
                key,
                theirs: mask(&theirs),
                ours: "(unset)".to_owned(),
            });
            continue;
        }
        let alias_ok = key == "CLAUDE_CODE_SUBAGENT_MODEL"
            && ALIAS_MODELS.contains(&theirs.to_lowercase().as_str());
        let Some(ours) = child.get(key) else { continue };
        if alias_ok || &theirs == ours {
            continue;
        }
        if key == "ANTHROPIC_AUTH_TOKEN" {
            found.push(Conflict {
                key,
                theirs: mask(&theirs),
                ours: mask(ours),
            });
        } else {
            found.push(Conflict {
                key,
                theirs,
                ours: ours.clone(),
            });
        }
    }
    found
}

/// Every tier whose env block would override the child's environment. The
/// child's own environment decides which user-tier file is read, so a profile
/// is checked against its own settings. Managed policy is never suppressed.
#[must_use]
pub fn settings_conflicts(child: &Vars, cwd: &Path, outranked: &[&str]) -> Vec<Found> {
    settings_tiers(child, cwd)
        .into_iter()
        .map(|t| {
            let skip: &[&str] = if t.tier == Tier::Managed {
                &[]
            } else {
                outranked
            };
            Found {
                tier: t.tier,
                conflicts: conflicts_in(&t.env, child, skip),
                path: t.path,
            }
        })
        .filter(|found| !found.conflicts.is_empty())
        .collect()
}

/// One line per conflicting key, named by the file a reader would open.
fn describe(found: &[Found]) -> Vec<String> {
    found
        .iter()
        .flat_map(|f| {
            let name = f
                .path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            f.conflicts.iter().map(move |c| {
                format!(
                    "  {}: {name} has {}, this session wants {}",
                    c.key, c.theirs, c.ours
                )
            })
        })
        .collect()
}

/// The files, each with its tier.
#[must_use]
pub fn files_of(found: &[Found]) -> String {
    found
        .iter()
        .map(|f| format!("{} ({})", f.path.display(), f.tier.name()))
        .collect::<Vec<_>>()
        .join(", ")
}

/// What is wrong, for the person.
#[must_use]
pub fn explain(found: &[Found]) -> String {
    let verb = if found.len() == 1 {
        "has an env block"
    } else {
        "have env blocks"
    };
    format!(
        "{} {verb} that Claude Code applies over the environment cdeck sets:\n{}",
        files_of(found),
        describe(found).join("\n")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn child(pairs: &[(&str, &str)]) -> Vars {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect()
    }

    fn block(text: &str) -> Map<String, Value> {
        serde_json::from_str(text).unwrap()
    }

    #[test]
    fn a_different_value_conflicts_and_the_same_one_does_not() {
        let ours = child(&[
            ("ANTHROPIC_BASE_URL", "http://127.0.0.1:1"),
            ("ANTHROPIC_MODEL", "m"),
        ]);
        let found = conflicts_in(
            &block(r#"{"ANTHROPIC_BASE_URL":"http://other","ANTHROPIC_MODEL":"m"}"#),
            &ours,
            &[],
        );
        assert_eq!(found.len(), 1);
        assert_eq!(found.first().map(|c| c.key), Some("ANTHROPIC_BASE_URL"));
    }

    #[test]
    fn keys_in_our_own_settings_tier_are_outranked_and_aliases_pass() {
        let ours = child(&[
            ("ANTHROPIC_BASE_URL", "http://r"),
            ("CLAUDE_CODE_SUBAGENT_MODEL", "glm-5"),
        ]);
        let theirs =
            block(r#"{"ANTHROPIC_BASE_URL":"http://x","CLAUDE_CODE_SUBAGENT_MODEL":"Haiku"}"#);
        assert_eq!(
            conflicts_in(&theirs, &ours, &["ANTHROPIC_BASE_URL"]),
            vec![]
        );
    }

    #[test]
    fn an_api_key_always_conflicts_and_secrets_are_masked() {
        let ours = child(&[("ANTHROPIC_AUTH_TOKEN", "zai-key-0123456789")]);
        let found = conflicts_in(
            &block(
                r#"{"ANTHROPIC_API_KEY":"sk-ant-0123456789","ANTHROPIC_AUTH_TOKEN":"other-token-9999"}"#,
            ),
            &ours,
            &[],
        );
        assert_eq!(found.len(), 2);
        assert!(
            found
                .iter()
                .all(|c| !c.theirs.contains("0123456789") && !c.ours.contains("0123456789"))
        );
    }

    #[test]
    fn reads_the_child_users_file_and_the_projects_and_skips_broken_files() {
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path().join("p");
        let project = dir.path().join("proj");
        std::fs::create_dir_all(project.join(".claude")).unwrap();
        std::fs::create_dir_all(&profile).unwrap();
        std::fs::write(
            profile.join("settings.json"),
            r#"{"env":{"ANTHROPIC_MODEL":"x"}}"#,
        )
        .unwrap();
        std::fs::write(project.join(".claude/settings.json"), "{not json").unwrap();
        std::fs::write(
            project.join(".claude/settings.local.json"),
            r#"{"env":{"ANTHROPIC_MODEL":"y"}}"#,
        )
        .unwrap();
        let ours = child(&[
            ("CLAUDE_CONFIG_DIR", &profile.to_string_lossy()),
            ("ANTHROPIC_MODEL", "z"),
        ]);
        let found = settings_conflicts(&ours, &project, &[]);
        let tiers: Vec<_> = found.iter().map(|f| f.tier.name()).collect();
        assert_eq!(tiers, ["user", "local"]);
        assert_eq!(
            describe(&found).first().map(String::as_str),
            Some("  ANTHROPIC_MODEL: settings.json has x, this session wants z")
        );
    }
}
