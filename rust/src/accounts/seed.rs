//! What a new profile starts with. Claude Code's own config file has around
//! ninety top-level keys and gains more each release, so this copies from an
//! allowlist. Anything identity-bearing, any entitlement cache and the projects
//! map with its tool permissions stay behind: a personal profile must not
//! inherit a company's model access or approved tools.

use std::io;
use std::path::PathBuf;

use crate::model::paths::canonical_config_dir;
use crate::model::store;
use serde_json::{Map, Value, json};

/// Preferences worth carrying over. Everything else is earned by logging in.
pub const SEED_ALLOWLIST: [&str; 6] = [
    "hasCompletedOnboarding",
    "lastOnboardingVersion",
    "theme",
    "installMethod",
    "autoUpdates",
    "autoUpdatesProtectedForNative",
];

/// MCP servers whose definition carries values in `env`, which are usually secrets.
#[must_use]
pub fn mcp_servers_with_secrets(servers: Option<&Value>) -> Vec<String> {
    servers
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter(|(_, value)| {
            value
                .get("env")
                .and_then(Value::as_object)
                .is_some_and(|env| !env.is_empty())
        })
        .map(|(name, _)| name.clone())
        .collect()
}

/// Paths the source config already trusts, so trust is copied and never invented.
#[must_use]
pub fn trusted_projects(source: &Value) -> Vec<String> {
    source
        .get("projects")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter(|(_, value)| value.get("hasTrustDialogAccepted") == Some(&Value::Bool(true)))
        .map(|(path, _)| path.clone())
        .collect()
}

/// The seed of a profile's `.claude.json` from the default installation's config.
#[must_use]
pub fn build_seed(source: &Value, mcp: bool, trust: bool) -> Value {
    let mut seed = Map::new();
    seed.insert("hasCompletedOnboarding".into(), true.into());
    for key in SEED_ALLOWLIST {
        if let Some(value) = source.get(key) {
            seed.insert((*key).into(), value.clone());
        }
    }
    seed.insert("hasCompletedOnboarding".into(), true.into());
    if mcp && let Some(servers) = source.get("mcpServers").filter(|v| v.is_object()) {
        seed.insert("mcpServers".into(), servers.clone());
    }
    if trust {
        let paths = trusted_projects(source);
        if !paths.is_empty() {
            let projects: Map<String, Value> = paths
                .iter()
                .map(|path| (path.clone(), json!({ "hasTrustDialogAccepted": true })))
                .collect();
            seed.insert("projects".into(), Value::Object(projects));
        }
    }
    Value::Object(seed)
}

/// Read the default installation's config file, for seeding a new profile (`{}` when unreadable).
#[must_use]
pub fn read_default_config(default_dir: &str) -> Value {
    let path = crate::accounts::paths::config_file_in(default_dir);
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or(Value::Object(Map::new()))
}

/// Write the seed into a profile's config directory, replacing nothing else.
pub fn write_seed(config_dir: &str, seed: &Value) -> io::Result<PathBuf> {
    let path = crate::accounts::paths::config_file_in(config_dir);
    store::write_json_atomic(&path, seed, 0o600)?;
    Ok(path)
}

/// The directory as the registry spells it.
#[must_use]
pub fn canonical(dir: &str) -> String {
    canonical_config_dir(dir, std::path::Path::new("/")).unwrap_or_else(|_| dir.to_owned())
}
