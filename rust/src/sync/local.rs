//! This machine's synced state, read (src/sync/state.js `snapshot`). The synced
//! state is a set of keys with JSON values:
//!
//! - `profile/<name>`: a profile as the registry keeps it, minus this machine's paths
//! - `secret/<name>`: its credential, for a Z.ai profile (a Claude login never syncs:
//!   `sync login` mints one per machine)
//! - `router`: the route table as written
//! - `active`: the account new sessions start on
//! - `pin/<folder>`: a folder's own account, the folder written from the home directory
//!
//! Never synced: the default login, usage, sessions, logs, the router token, the Google
//! sign-in and the vault key.

use std::path::{Path, PathBuf};

use crate::model::api::Client;
use crate::model::credentials::{SystemSecurity, read_keychain};
use crate::model::env::Env;
use crate::model::paths::{Home, canonical_config_dir};
use crate::model::registry::{Kind, Profile, Provider, Registry};
use crate::model::store::{self, Read};
use serde_json::{Map, Value, json};

use crate::model::collate::locale_compare;

/// The profile fields that describe it on any machine; `dir` and credential service names are this machine's.
const PORTABLE: [&str; 8] = [
    "provider",
    "share",
    "label",
    "url",
    "network",
    "model",
    "equivalent",
    "account",
];
/// The machine-wide default account.
pub const DEFAULT_ACCOUNT: &str = "claude";

/// This machine's synced state and the way to change it.
pub struct Local<'a> {
    pub home: &'a Home,
    pub env: &'a Env,
    /// The person's home directory: pinned folders under it travel as `~/...`.
    pub user_home: PathBuf,
    /// The daemon, for profile changes; connected on first use unless given.
    pub daemon: Option<Client>,
}

impl<'a> Local<'a> {
    #[must_use]
    pub fn new(home: &'a Home, env: &'a Env) -> Self {
        let user_home = env
            .get("HOME")
            .or_else(|| env.get("USERPROFILE"))
            .map_or_else(|| PathBuf::from("/"), PathBuf::from);
        Self {
            home,
            env,
            user_home,
            daemon: None,
        }
    }

    pub(crate) fn registry(&self) -> Registry {
        let cwd = std::env::current_dir().unwrap_or_default();
        let (registry, warnings) = Registry::read(&self.home.registry(), &cwd);
        for warning in warnings {
            tracing::warn!("{warning}");
        }
        registry
    }

    pub(crate) fn accounts_path(&self) -> PathBuf {
        self.home.root().join("accounts.json")
    }

    /// The accounts file as Node reads it: the active account, when it was set, and the pins by real folder.
    pub(crate) fn accounts(&self) -> Accounts {
        let raw = match store::read_json(&self.accounts_path()) {
            Read::Json(value) => value,
            _ => json!({}),
        };
        let active = raw
            .get("active")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|a| !a.is_empty())
            .unwrap_or(DEFAULT_ACCOUNT)
            .to_owned();
        let mut pins: Vec<(String, String)> = Vec::new();
        for (dir, account) in raw
            .get("pins")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
        {
            let account = account.as_str().map(str::trim).filter(|a| !a.is_empty());
            if let (Some(account), false) = (account, dir.trim().is_empty()) {
                let folder = real_folder(dir);
                match pins.iter_mut().find(|(d, _)| *d == folder) {
                    Some(held) => account.clone_into(&mut held.1),
                    None => pins.push((folder, account.to_owned())),
                }
            }
        }
        Accounts {
            active,
            since: raw.get("since").and_then(Value::as_str).map(str::to_owned),
            pins,
        }
    }

    /// A folder as synced: from the home directory when it is under it, so it lands on the same place on every machine.
    #[must_use]
    pub fn portable_folder(&self, dir: &str) -> String {
        match Path::new(dir).strip_prefix(&self.user_home) {
            Ok(rel) if !rel.as_os_str().is_empty() => format!("~/{}", rel.display()),
            _ => dir.to_owned(),
        }
    }

    /// A synced folder as this machine names it.
    #[must_use]
    pub fn local_folder(&self, folder: &str) -> PathBuf {
        folder
            .strip_prefix("~/")
            .map_or_else(|| PathBuf::from(folder), |rest| self.user_home.join(rest))
    }

    /// This machine's synced state, as keys and values in the order Node lists them.
    pub fn snapshot(&self) -> Vec<(String, Value)> {
        let mut out = Vec::new();
        let registry = self.registry();
        let mut profiles: Vec<&Profile> = registry.profiles.iter().collect();
        profiles.sort_by(|a, b| locale_compare(&a.name, &b.name));
        for profile in profiles {
            out.push((format!("profile/{}", profile.name), portable(profile)));
            if let Some(secret) = self.secret_of(profile) {
                out.push((format!("secret/{}", profile.name), secret));
            }
        }
        // The table as written, not as loaded with defaults: a machine that never touched routing has nothing to say.
        match store::read_json(&self.home.route_table()) {
            Read::Json(written) => out.push(("router".to_owned(), written)),
            Read::Unreadable(why) => tracing::warn!(%why, "router.json is unreadable; not synced"),
            Read::Missing => {}
        }
        let accounts = self.accounts();
        if accounts.active != DEFAULT_ACCOUNT {
            out.push(("active".to_owned(), Value::String(accounts.active.clone())));
        }
        for (dir, account) in &accounts.pins {
            out.push((
                format!("pin/{}", self.portable_folder(dir)),
                Value::String(account.clone()),
            ));
        }
        out
    }

    /// A Z.ai profile's synced credential: its key and the account's email.
    fn secret_of(&self, profile: &Profile) -> Option<Value> {
        let Kind::Login {
            provider: Provider::Zai,
            ..
        } = &profile.kind
        else {
            return None;
        };
        let key = self.zai_key(&profile.name)?;
        let email = self.zai_email(&profile.name).unwrap_or_default();
        Some(json!({ "kind": "zai", "apiKey": key, "email": email }))
    }

    /// The profile's directory root (the parent of its config directory).
    pub(crate) fn profile_root(profile: &Profile) -> Option<PathBuf> {
        let Kind::Login { dir, .. } = &profile.kind else {
            return None;
        };
        Path::new(dir).parent().map(Path::to_path_buf)
    }

    pub(crate) fn zai_account(root: &Path) -> String {
        let dirname = root
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        format!("zai:{dirname}")
    }

    pub(crate) fn keychain_in_use(&self) -> bool {
        cfg!(target_os = "macos") && !self.env.flag("ZCLAUDE_NO_KEYCHAIN")
    }

    fn zai_key(&self, name: &str) -> Option<String> {
        let registry = self.registry();
        let root = Self::profile_root(registry.get(name)?)?;
        let key = if self.keychain_in_use() {
            read_keychain(&SystemSecurity, "zclaude", &Self::zai_account(&root))
                .ok()
                .flatten()
        } else {
            let text = std::fs::read_to_string(root.join("zai-credentials.json")).ok()?;
            let value: Value = serde_json::from_str(&text).ok()?;
            value
                .get("apiKey")
                .and_then(Value::as_str)
                .map(str::to_owned)
        };
        key.map(|k| k.trim().to_owned()).filter(|k| !k.is_empty())
    }

    fn zai_email(&self, name: &str) -> Option<String> {
        let registry = self.registry();
        let root = Self::profile_root(registry.get(name)?)?;
        let from = |file: &str| match store::read_json(&root.join(file)) {
            Read::Json(v) => v.get("email").and_then(Value::as_str).map(str::to_owned),
            _ => None,
        };
        let mut email = if self.keychain_in_use() {
            None
        } else {
            from("zai-credentials.json")
        };
        if email.is_none() {
            email = from("zai-profile.json");
        }
        email
    }

    /// Each Z.ai profile's `zai-profile.json`, whose time says its credential changed.
    #[must_use]
    pub fn zai_profile_files(&self) -> Vec<PathBuf> {
        self.registry()
            .profiles
            .iter()
            .filter(|p| {
                matches!(
                    p.kind,
                    Kind::Login {
                        provider: Provider::Zai,
                        ..
                    }
                )
            })
            .filter_map(Self::profile_root)
            .map(|root| root.join("zai-profile.json"))
            .collect()
    }
}

/// The accounts file, read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Accounts {
    pub active: String,
    pub since: Option<String>,
    pub pins: Vec<(String, String)>,
}

/// A folder as a process started in it sees it: absolute, and through any symlink to the
/// real path, because that is what the working directory reports. A folder that does not
/// exist yet keeps its spelling.
pub(crate) fn real_folder(dir: &str) -> String {
    let cwd = std::env::current_dir().unwrap_or_default();
    let canonical = canonical_config_dir(dir, &cwd).unwrap_or_else(|_| dir.to_owned());
    std::fs::canonicalize(&canonical).map_or(canonical, |real| real.display().to_string())
}

/// The record's portable fields, in Node's order, those it has.
fn portable(profile: &Profile) -> Value {
    let record = profile.to_value();
    let mut out = Map::new();
    for field in PORTABLE {
        if let Some(value) = record.get(field) {
            out.insert(field.to_owned(), value.clone());
        }
    }
    Value::Object(out)
}

#[cfg(test)]
mod local_tests;
