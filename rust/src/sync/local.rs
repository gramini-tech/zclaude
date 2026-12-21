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

use crate::model::active::Accounts;
use crate::model::api::Client;
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::model::registry::{Profile, Registry};
use crate::model::store::{self, Read};
use crate::providers::driver;
use serde_json::{Map, Value, json};

use crate::model::collate::locale_compare;
use crate::model::keychain::SystemKeychain;

/// The profile fields that describe it on any machine; `dir` and credential service names are this machine's.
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

    /// The accounts file as Node reads it (the model's reader).
    pub(crate) fn accounts(&self) -> Accounts {
        Accounts::read(self.home, &std::env::current_dir().unwrap_or_default())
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

    /// A profile's synced credential where its driver says the secret syncs: the key and the
    /// account's email.
    fn secret_of(&self, profile: &Profile) -> Option<Value> {
        if !driver(profile.provider).auth().first()?.syncs {
            return None;
        }
        let key = self.zai_key(&profile.name)?;
        let email = self.zai_email(&profile.name).unwrap_or_default();
        Some(json!({ "kind": "zai", "apiKey": key, "email": email }))
    }

    /// The profile's directory root (the parent of its config directory).
    pub(crate) fn profile_root(profile: &Profile) -> Option<PathBuf> {
        Path::new(profile.dir()?).parent().map(Path::to_path_buf)
    }

    fn zai_key(&self, name: &str) -> Option<String> {
        let registry = self.registry();
        let root = Self::profile_root(registry.get(name)?)?;
        crate::accounts::store::zai_key_at(&root, self.env, &SystemKeychain)
            .ok()
            .flatten()
            .map(|(key, _)| key)
    }

    fn zai_email(&self, name: &str) -> Option<String> {
        let registry = self.registry();
        let root = Self::profile_root(registry.get(name)?)?;
        let from = |file: &str| match store::read_json(&root.join(file)) {
            Read::Json(v) => v.get("email").and_then(Value::as_str).map(str::to_owned),
            _ => None,
        };
        let mut email = from("zai-credentials.json");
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
                driver(p.provider)
                    .auth()
                    .first()
                    .is_some_and(|scheme| scheme.syncs)
            })
            .filter_map(Self::profile_root)
            .map(|root| root.join("zai-profile.json"))
            .collect()
    }
}

/// The record as it syncs: the provider and the facts another machine needs, never this
/// machine's own (`createdAt`, the config directory's path, the roles).
#[must_use]
pub(crate) fn portable(profile: &Profile) -> Value {
    let record = profile.to_value();
    let mut out = Map::new();
    for field in [
        "provider", "label", "server", "endpoint", "limits", "headers", "lock",
    ] {
        if let Some(value) = record.get(field) {
            out.insert(field.into(), value.clone());
        }
    }
    if let Some(login) = record.get("login").and_then(Value::as_object).cloned() {
        let mut login = login;
        let _ = login.shift_remove("dir");
        out.insert("login".into(), Value::Object(login));
    }
    Value::Object(out)
}

#[cfg(test)]
mod local_tests;
