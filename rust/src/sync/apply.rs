//! Making this machine's state hold a value the vault has (src/sync/state.js
//! `apply`). A synced profile is created and removed through the daemon's profile
//! endpoints, as `cdeck account add` and `remove` do, so it is indistinguishable
//! from one made here; the credential, route table, active account and pins are
//! written as their own writers write them.

use crate::model::api::Client;
use crate::model::route_table::RouteTable;
use serde_json::{Map, Value, json};

use crate::accounts::clock::Now;
use crate::accounts::store::GivenKey;
use crate::model::active::{Accounts, real_folder};
use crate::model::keychain::SystemKeychain;
use crate::model::time::{iso, now_ms};
use crate::providers::ProviderId;
use crate::sync::error::{Result, SyncError};
use crate::sync::local::{DEFAULT_ACCOUNT, Local, SECRET_KIND_KEY, syncs_key};

impl Local<'_> {
    fn daemon(&mut self) -> Result<&Client> {
        if self.daemon.is_none() {
            self.daemon = Some(Client::connect(self.home).map_err(|e| {
                SyncError::local(format!(
                    "profiles are changed through the daemon: {}",
                    e.message
                ))
            })?);
        }
        self.daemon
            .as_ref()
            .ok_or_else(|| SyncError::local("no daemon"))
    }

    /// Make this machine's state hold `value` at `key` (null: remove it); what was done, for the log and `sync status`.
    pub fn apply(&mut self, key: &str, value: &Value) -> Result<String> {
        let (kind, name) = key.split_once('/').unwrap_or((key, ""));
        match kind {
            "profile" => self.apply_profile(name, value),
            "secret" => self.apply_secret(name, value),
            "router" => self.apply_router(value),
            "active" => {
                let account = value
                    .as_str()
                    .filter(|a| !a.is_empty())
                    .unwrap_or(DEFAULT_ACCOUNT);
                self.set_active(account)?;
                Ok(format!("new sessions start on {account}"))
            }
            "pin" => self.apply_pin(name, value),
            _ => {
                tracing::warn!(key, "a synced key this cdeck does not know");
                Ok(format!(
                    "{key} is not something this cdeck syncs; update cdeck"
                ))
            }
        }
    }

    fn apply_profile(&mut self, name: &str, value: &Value) -> Result<String> {
        let exists = self.registry().get(name).is_some();
        let path = format!("profiles/{}", escape(name));
        if value.is_null() {
            if !exists {
                return Ok(format!("{name} already gone"));
            }
            let registry = self.registry();
            self.daemon()?.delete(&path)?;
            // The daemon takes a profile's key with it; a key left over (a tombstone for the
            // secret finds no profile to hang on) would be an orphan nothing reads.
            if let Some(profile) = registry.get(name).filter(|p| syncs_key(p.provider, p.auth)) {
                crate::accounts::store::delete_key(
                    self.home,
                    &registry,
                    &profile.name,
                    self.env,
                    &SystemKeychain,
                );
            }
            return Ok(format!("{name} removed"));
        }
        // A value an earlier cdeck wrote to the vault is in the registry's version 1 shape;
        // the registry's one converter reads it.
        let value =
            &crate::model::registry::v1::convert_synced(value).unwrap_or_else(|| value.clone());
        let fields = value.as_object().cloned().unwrap_or_default();
        if !exists && crate::providers::models_only(provider_of(&fields)) {
            self.create_key_profile(name, &fields)?;
            return Ok(format!("{name} added"));
        }
        if !exists {
            // Made as `account add` makes it: the provider and what it needs to exist, then
            // the rest patched on as the daemon's own clients do.
            let provider = fields
                .get("provider")
                .cloned()
                .unwrap_or_else(|| "anthropic".into());
            let mut body = Map::new();
            body.insert("name".into(), name.into());
            body.insert("provider".into(), provider.clone());
            if let Some(share) = fields.get("login").and_then(|login| login.get("share")) {
                body.insert("share".into(), share.clone());
            }
            if let Some(server) = fields.get("server") {
                for field in ["url", "network", "model"] {
                    if let Some(part) = server.get(field) {
                        body.insert(field.into(), part.clone());
                    }
                }
                if let Some(stand_in) = server.get("standIn") {
                    body.insert("equivalent".into(), stand_in.clone());
                }
            }
            self.daemon()?.post("profiles", &Value::Object(body))?;
            let mut changed: Map<String, Value> = fields
                .iter()
                .filter(|(k, _)| {
                    matches!(
                        k.as_str(),
                        "label" | "endpoint" | "limits" | "headers" | "lock"
                    )
                })
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            if let Some(account) = fields.get("login").and_then(|login| login.get("account")) {
                changed.insert("account".into(), account.clone());
            }
            if !changed.is_empty() {
                self.daemon()?.patch(&path, &Value::Object(changed))?;
            }
            return Ok(format!("{name} added"));
        }
        let mut changes: Map<String, Value> = fields
            .into_iter()
            .filter(|(k, _)| k != "provider")
            .collect();
        // A record without a lock is an unlocked profile: the lock was lifted on the other machine.
        if !changes.contains_key("lock")
            && self.registry().get(name).is_some_and(|p| p.lock.is_some())
        {
            changes.insert("lock".into(), Value::Null);
        }
        self.daemon()?.patch(&path, &Value::Object(changes))?;
        Ok(format!("{name} updated"))
    }

    /// Move this machine's profile `name` aside to `<name>-<host>` (a free name), keeping its
    /// directory and login, so a same-named profile from the vault can take the name.
    pub fn move_aside(&mut self, name: &str, label: &str) -> Result<String> {
        let taken: Vec<String> = self
            .registry()
            .profiles
            .iter()
            .map(|p| p.name.clone())
            .collect();
        let base = format!("{name}-{}", host_tag(label));
        let mut target = base.clone();
        let mut suffix = 2_u32;
        while taken.contains(&target) {
            target = format!("{base}-{suffix}");
            suffix += 1;
        }
        self.daemon()?.patch(
            &format!("profiles/{}", escape(name)),
            &json!({ "name": target }),
        )?;
        tracing::info!(from = name, to = %target, "profile moved aside for the vault's of the same name");
        Ok(target)
    }

    fn apply_secret(&self, name: &str, value: &Value) -> Result<String> {
        let registry = self.registry();
        let Some(profile) = registry.get(name) else {
            return Ok(format!(
                "{name}: its profile is not here yet; the key waits for it"
            ));
        };
        let syncs = syncs_key(profile.provider, profile.auth);
        if value.is_null() {
            if syncs {
                crate::accounts::store::delete_key(
                    self.home,
                    &registry,
                    name,
                    self.env,
                    &SystemKeychain,
                );
            }
            return Ok(format!("{name}'s synced credential removed"));
        }
        let Some(secret) = SyncedKey::read(value) else {
            return Ok(format!(
                "{name}: a credential kind this cdeck does not know"
            ));
        };
        if !syncs || secret.provider != profile.provider.as_str() {
            return Ok(format!(
                "{name}: a {} key does not belong to a {} profile; not stored",
                secret.provider,
                profile.provider.as_str()
            ));
        }
        if secret.api_key.is_empty() {
            return Err(SyncError::local("a synced key is empty"));
        }
        crate::accounts::store::save_key(
            self.home,
            &registry,
            name,
            &GivenKey {
                api_key: secret.api_key,
                email: secret.email,
                user_id: String::new(),
                key_name: String::new(),
                source: "sync".to_owned(),
            },
            self.env,
            &SystemKeychain,
            Now::real(),
        )
        .map_err(|e| SyncError::local(format!("could not store the key: {e}")))?;
        Ok(format!("{name}'s {} key stored", secret.provider))
    }

    /// A profile that holds only a key has no login for the daemon's `POST profiles` to make
    /// and no key yet to make it with (the key arrives as its own value, after the record), so
    /// the record is written to the registry as `account add` writes it, from the synced fields.
    fn create_key_profile(&self, name: &str, fields: &Map<String, Value>) -> Result<()> {
        let mut registry = self.registry();
        let mut entry = fields.clone();
        entry.insert("name".into(), name.into());
        registry
            .put(
                &Value::Object(entry),
                &iso(now_ms()),
                &std::env::current_dir().unwrap_or_default(),
                None,
            )
            .map_err(|e| SyncError::local(format!("could not add {name}: {e}")))?;
        crate::accounts::create::save_registry(self.home, &registry)
            .map_err(|e| SyncError::local(format!("could not write the registry: {e}")))
    }

    /// Node's `writeRouterConfig`: `_readme` first (the default when the value has none), then the
    /// rest, written whole; the shim's launch table is rebuilt on the next launch.
    fn apply_router(&self, value: &Value) -> Result<String> {
        let Some(object) = value.as_object() else {
            return Ok("router table left alone".to_owned());
        };
        RouteTable::write_value(self.home, object)
            .map_err(|e| SyncError::local(format!("could not write the route table: {e}")))?;
        Ok("router table updated".to_owned())
    }

    fn write_accounts(
        &self,
        active: &str,
        since: Option<&str>,
        pins: &[(String, String)],
    ) -> Result<()> {
        Accounts {
            active: active.to_owned(),
            since: since.map(str::to_owned),
            pins: pins.to_vec(),
        }
        .save(self.home)
        .map_err(|e| SyncError::local(format!("could not write accounts.json: {e}")))
    }

    fn set_active(&self, account: &str) -> Result<()> {
        let current = self.accounts();
        self.write_accounts(account, Some(&iso(now_ms())), &current.pins)
    }

    fn apply_pin(&self, folder: &str, value: &Value) -> Result<String> {
        let dir = self.local_folder(folder);
        if !dir.is_dir() {
            return Ok(format!(
                "{folder} is not on this machine; its pin waits for it"
            ));
        }
        let key = real_folder(
            &dir.display().to_string(),
            &std::env::current_dir().unwrap_or_default(),
        );
        let current = self.accounts();
        let mut pins: Vec<(String, String)> = current
            .pins
            .into_iter()
            .filter(|(d, _)| *d != key)
            .collect();
        let account = value.as_str().filter(|a| !a.is_empty());
        if let Some(account) = account {
            // A new pin goes last; an existing one keeps its place.
            let at = self
                .accounts()
                .pins
                .iter()
                .position(|(d, _)| *d == key)
                .unwrap_or(pins.len());
            pins.insert(at.min(pins.len()), (key, account.to_owned()));
        }
        self.write_accounts(&current.active, current.since.as_deref(), &pins)?;
        Ok(match account {
            Some(a) => format!("{folder} pinned to {a}"),
            None => format!("{folder} unpinned"),
        })
    }
}

/// The provider a synced profile record names (Anthropic when it names none, as the record's
/// readers take it).
fn provider_of(fields: &Map<String, Value>) -> ProviderId {
    fields
        .get("provider")
        .and_then(Value::as_str)
        .and_then(ProviderId::parse)
        .unwrap_or(ProviderId::Anthropic)
}

/// A synced `secret/<name>` value as this cdeck reads it.
struct SyncedKey {
    provider: String,
    api_key: String,
    email: String,
}

impl SyncedKey {
    /// `{kind: "key", provider, apiKey, email?}`; also the shape an earlier cdeck wrote,
    /// `{kind: "zai", apiKey, email}`, which is a key of provider zai. That one-time reader is
    /// deleted the release after the laptop and the mini have both run it (then every
    /// vault value is the new shape: a round re-pushes what its machine holds).
    fn read(value: &Value) -> Option<Self> {
        let text = |field: &str| {
            value
                .get(field)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned()
        };
        let provider = match value.get("kind").and_then(Value::as_str)? {
            SECRET_KIND_KEY => text("provider"),
            "zai" => "zai".to_owned(),
            _ => return None,
        };
        Some(Self {
            provider,
            api_key: text("apiKey"),
            email: text("email"),
        })
    }
}

/// A short machine name for a profile moved aside: "MacBook-Pro.local" becomes "macbook-pro".
#[must_use]
pub fn host_tag(label: &str) -> String {
    let lower = label.to_lowercase();
    let trimmed = lower.strip_suffix(".local").unwrap_or(&lower);
    let words: Vec<&str> = trimmed
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    if words.is_empty() {
        "here".to_owned()
    } else {
        words.join("-")
    }
}

fn escape(name: &str) -> String {
    url::form_urlencoded::byte_serialize(name.as_bytes()).collect()
}

#[cfg(test)]
mod apply_tests;
