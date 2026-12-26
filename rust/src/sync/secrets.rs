//! What sync keeps in this machine's own secret store (src/sync/secrets.js): the
//! Google sign-in's refresh token, the vault key, and this machine's device key.
//! None is ever uploaded. In the machine's secure store under services of their own
//! (`model::keychain`), else in `sync/secrets.json` (0600); a read looks in the store, then in
//! the file. A process the store shuts out (an SSH session) is served by the keys agent on macOS.
//! Windows opens its Credential Manager to nobody signed in over SSH, and has no agent: there such
//! a process keeps its secrets in the file, which is then the newest copy and is read first.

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
            Self::Google => "cdeck-sync-google",
            Self::Vault => "cdeck-sync-vault",
            Self::Device => "cdeck-sync-device",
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

/// The store of one cdeck home.
pub struct Secrets<'a> {
    pub home: &'a Home,
    pub env: &'a Env,
}

impl Secrets<'_> {
    fn file(&self) -> std::path::PathBuf {
        sync_dir(self.home).join("secrets.json")
    }

    fn stored(&self) -> Map<String, Value> {
        match store::read_json(&self.file()) {
            Read::Json(Value::Object(map)) => map,
            _ => Map::new(),
        }
    }

    fn file_value(&self, which: Secret) -> Option<String> {
        self.stored()
            .get(which.key())
            .and_then(Value::as_str)
            .inspect(|secret| crate::model::logger::keep_out(secret))
            .map(str::to_owned)
    }

    fn put_file(&self, map: &Map<String, Value>) -> Result<(), SecretError> {
        store::write_json_atomic(&self.file(), map, 0o600).map_err(|e| SecretError::File {
            path: self.file().display().to_string(),
            detail: e.to_string(),
        })
    }

    /// Drop a secret from the file, when a copy is there: the store is its one home now.
    fn drop_from_file(&self, which: Secret) -> Result<(), SecretError> {
        let mut map = self.stored();
        if map.remove(which.key()).is_some() {
            self.put_file(&map)?;
        }
        Ok(())
    }

    /// Whether this process keeps its secrets in the secure store.
    fn in_store(&self) -> bool {
        keychain::available(self.env)
    }

    /// Ask the keys agent in the store's place (a process the store shuts out, in an SSH session).
    fn via_agent(
        &self,
        which: Secret,
        op: &str,
        value: Option<&str>,
    ) -> Result<Option<String>, SecretError> {
        keys_agent::ask(
            self.home,
            self.env,
            op,
            which.service(),
            &credential_account(self.env),
            value,
        )
        .map(|reply| reply.and_then(|v| v.as_str().map(str::to_owned)))
        .map_err(SecretError::Agent)
    }

    /// The store's answer, when this process uses the store; `None` when it does not.
    fn item<T>(
        &self,
        which: Secret,
        ask: impl FnOnce(&OwnItem, &str) -> Result<T, KeychainError>,
    ) -> Result<Option<T>, SecretError> {
        if !self.in_store() {
            return Ok(None);
        }
        let item = OwnItem::new(which.service())?;
        ask(&item, &credential_account(self.env))
            .map(Some)
            .map_err(Into::into)
    }

    pub fn read(&self, which: Secret) -> Result<Option<String>, SecretError> {
        if cfg!(windows)
            && let Some(value) = self.file_value(which)
        {
            return Ok(Some(value));
        }
        let found = match self.item(which, |item, account| {
            keychain::read(&SystemKeychain, item, account)
        }) {
            Err(SecretError::Keychain(KeychainError::ShutOut(_)))
                if keys_agent::usable(self.env) =>
            {
                Some(self.via_agent(which, "read", None)?)
            }
            found => found?,
        };
        Ok(found.flatten().or_else(|| self.file_value(which)))
    }

    pub fn write(&self, which: Secret, value: &str) -> Result<(), SecretError> {
        let stored = match self.item(which, |item, account| {
            keychain::write(&SystemKeychain, item, account, value)
        }) {
            Err(SecretError::Keychain(KeychainError::ShutOut(_)))
                if keys_agent::usable(self.env) =>
            {
                self.via_agent(which, "write", Some(value))
                    .map(|_| Some(()))?
            }
            Err(SecretError::Keychain(KeychainError::ShutOut(_))) if cfg!(windows) => None,
            stored => stored?,
        };
        if stored == Some(()) {
            return self.drop_from_file(which);
        }
        let mut map = self.stored();
        map.insert(which.key().to_owned(), Value::String(value.to_owned()));
        self.put_file(&map)
    }

    /// Forget a secret; a missing one is success.
    pub fn remove(&self, which: Secret) -> Result<(), SecretError> {
        match self.item(which, |item, account| {
            keychain::remove(&SystemKeychain, item, account).map(|_| ())
        }) {
            Err(SecretError::Keychain(KeychainError::ShutOut(_)))
                if keys_agent::usable(self.env) =>
            {
                self.via_agent(which, "remove", None)?;
            }
            Err(SecretError::Keychain(KeychainError::ShutOut(_)))
                if cfg!(windows) && self.file_value(which).is_some() => {}
            removed => {
                removed?;
            }
        }
        self.drop_from_file(which)
    }
}

#[cfg(test)]
mod secrets_tests;
