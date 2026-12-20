//! What sync keeps in this machine's own secret store (src/sync/secrets.js): the
//! Google sign-in's refresh token, the vault key, and this machine's device key.
//! None is ever uploaded. In the macOS Keychain under services of their own, else
//! in `sync/secrets.json` (0600). A process the Keychain shuts out (an SSH
//! session) is served by the keys agent.

use crate::model::credentials::credential_account;
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::model::store::{self, Read};
use serde_json::{Map, Value};

use crate::model::keychain::{self, KeychainError, OwnItem, SystemKeychain};
use crate::sync::keys_agent;
use crate::sync::state::sync_dir;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Secret {
    Google,
    Vault,
    Device,
}

impl Secret {
    #[must_use]
    pub const fn service(self) -> &'static str {
        match self {
            Self::Google => "zclaude-sync-google",
            Self::Vault => "zclaude-sync-vault",
            Self::Device => "zclaude-sync-device",
        }
    }

    const fn key(self) -> &'static str {
        match self {
            Self::Google => "google",
            Self::Vault => "vault",
            Self::Device => "device",
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum SecretError {
    #[error(transparent)]
    Keychain(#[from] KeychainError),
    #[error("could not use {path}: {detail}")]
    File { path: String, detail: String },
    #[error("the keys agent: {0}")]
    Agent(String),
}

/// The store of one zclaude home.
pub struct Secrets<'a> {
    pub home: &'a Home,
    pub env: &'a Env,
}

impl Secrets<'_> {
    fn keychain(&self) -> bool {
        cfg!(target_os = "macos") && !self.env.flag("ZCLAUDE_NO_KEYCHAIN")
    }

    fn file(&self) -> std::path::PathBuf {
        sync_dir(self.home).join("secrets.json")
    }

    fn stored(&self) -> Map<String, Value> {
        match store::read_json(&self.file()) {
            Read::Json(Value::Object(map)) => map,
            _ => Map::new(),
        }
    }

    fn put_file(&self, map: &Map<String, Value>) -> Result<(), SecretError> {
        store::write_json_atomic(&self.file(), map, 0o600).map_err(|e| SecretError::File {
            path: self.file().display().to_string(),
            detail: e.to_string(),
        })
    }

    pub fn read(&self, which: Secret) -> Result<Option<String>, SecretError> {
        if !self.keychain() {
            let stored = self.stored();
            return Ok(stored
                .get(which.key())
                .and_then(Value::as_str)
                .map(str::to_owned));
        }
        let item = OwnItem::new(which.service())?;
        let account = credential_account(self.env);
        match keychain::read(&SystemKeychain, &item, &account) {
            Err(KeychainError::ShutOut(_)) if keys_agent::usable(self.env) => {
                let reply =
                    keys_agent::ask(self.home, self.env, "read", which.service(), &account, None)
                        .map_err(SecretError::Agent)?;
                Ok(reply.and_then(|v| v.as_str().map(str::to_owned)))
            }
            other => Ok(other?),
        }
    }

    pub fn write(&self, which: Secret, value: &str) -> Result<(), SecretError> {
        if !self.keychain() {
            let mut map = self.stored();
            map.insert(which.key().to_owned(), Value::String(value.to_owned()));
            return self.put_file(&map);
        }
        let item = OwnItem::new(which.service())?;
        let account = credential_account(self.env);
        match keychain::write(&SystemKeychain, &item, &account, value) {
            Err(KeychainError::ShutOut(_)) if keys_agent::usable(self.env) => keys_agent::ask(
                self.home,
                self.env,
                "write",
                which.service(),
                &account,
                Some(value),
            )
            .map(|_| ())
            .map_err(SecretError::Agent),
            other => Ok(other?),
        }
    }

    /// Forget a secret; a missing one is success.
    pub fn remove(&self, which: Secret) -> Result<(), SecretError> {
        if !self.keychain() {
            let mut map = self.stored();
            if map.remove(which.key()).is_some() {
                self.put_file(&map)?;
            }
            return Ok(());
        }
        let item = OwnItem::new(which.service())?;
        let account = credential_account(self.env);
        match keychain::remove(&SystemKeychain, &item, &account) {
            Err(KeychainError::ShutOut(_)) if keys_agent::usable(self.env) => keys_agent::ask(
                self.home,
                self.env,
                "remove",
                which.service(),
                &account,
                None,
            )
            .map(|_| ())
            .map_err(SecretError::Agent),
            other => other.map(|_| ()).map_err(Into::into),
        }
    }
}

#[cfg(test)]
mod secrets_tests;
