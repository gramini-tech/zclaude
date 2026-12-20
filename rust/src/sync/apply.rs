//! Making this machine's state hold a value the vault has (src/sync/state.js
//! `apply`). A synced profile is created and removed through the daemon's profile
//! endpoints, as `zclaude account add` and `remove` do, so it is indistinguishable
//! from one made here; the credential, route table, active account and pins are
//! written as their own writers write them.

use std::path::Path;

use crate::model::api::Client;
use crate::model::registry::{Kind, Provider};
use crate::model::route_table::RouteTable;
use crate::model::store;
use serde_json::{Map, Value, json};

use crate::model::keychain::{self, OwnItem, SystemKeychain};
use crate::model::time::{iso, now_ms};
use crate::sync::error::{Result, SyncError};
use crate::sync::local::{DEFAULT_ACCOUNT, Local, real_folder};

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
                tracing::warn!(key, "a synced key this zclaude does not know");
                Ok(format!(
                    "{key} is not something this zclaude syncs; update zclaude"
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
            self.daemon()?.delete(&path)?;
            return Ok(format!("{name} removed"));
        }
        let fields = value.as_object().cloned().unwrap_or_default();
        if !exists {
            let provider = fields
                .get("provider")
                .and_then(Value::as_str)
                .unwrap_or("anthropic");
            let mut body = Map::new();
            body.insert("name".into(), name.into());
            if provider == "vllm" {
                body.extend(fields.clone());
                self.daemon()?.post("profiles", &Value::Object(body))?;
            } else {
                body.insert("provider".into(), provider.into());
                if let Some(share) = fields.get("share") {
                    body.insert("share".into(), share.clone());
                }
                self.daemon()?.post("profiles", &Value::Object(body))?;
                let changed: Map<String, Value> = fields
                    .iter()
                    .filter(|(k, _)| matches!(k.as_str(), "label" | "account"))
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect();
                if !changed.is_empty() {
                    self.daemon()?.patch(&path, &Value::Object(changed))?;
                }
            }
            return Ok(format!("{name} added"));
        }
        let changes: Map<String, Value> = fields
            .into_iter()
            .filter(|(k, _)| k != "provider")
            .collect();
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
        let root = Local::profile_root(profile)
            .ok_or_else(|| SyncError::local(format!("{name} has no directory for a key")))?;
        let is_zai = matches!(
            &profile.kind,
            Kind::Login {
                provider: Provider::Zai,
                ..
            }
        );
        if value.is_null() {
            if is_zai {
                self.delete_zai(&root)?;
            }
            return Ok(format!("{name}'s synced credential removed"));
        }
        if value.get("kind").and_then(Value::as_str) == Some("zai") {
            let key = value
                .get("apiKey")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let email = value
                .get("email")
                .and_then(Value::as_str)
                .unwrap_or_default();
            self.save_zai(&root, key, email)?;
            return Ok(format!("{name}'s Z.ai key stored"));
        }
        Ok(format!(
            "{name}: a credential kind this zclaude does not know"
        ))
    }

    /// Node's `saveCredential` with source "sync": the key in the Keychain on macOS (never on disk
    /// there), else in the profile's credentials file; the metadata beside it.
    fn save_zai(&self, root: &Path, key: &str, email: &str) -> Result<()> {
        if key.is_empty() {
            return Err(SyncError::local("a synced Z.ai key is empty"));
        }
        let now = iso(now_ms());
        let location = if self.keychain_in_use() {
            "keychain"
        } else {
            "file"
        };
        if location == "keychain" {
            let item = OwnItem::new("zclaude")?;
            let account = Local::zai_account(root);
            keychain::remove(&SystemKeychain, &item, &account)?;
            keychain::write(&SystemKeychain, &item, &account, key)?;
        } else {
            let credentials = json!({
                "version": 1, "apiKey": key, "email": email, "userId": "", "keyName": "", "createdAt": now,
            });
            store::write_json_atomic(&root.join("zai-credentials.json"), &credentials, 0o600)
                .map_err(|e| SyncError::local(format!("could not store the key: {e}")))?;
        }
        let meta = json!({
            "version": 1, "email": email, "userId": "", "keyName": "", "source": "sync",
            "location": location, "createdAt": now,
        });
        store::write_json_atomic(&root.join("zai-profile.json"), &meta, 0o600)
            .map_err(|e| SyncError::local(format!("could not store the key's details: {e}")))
    }

    fn delete_zai(&self, root: &Path) -> Result<()> {
        if self.keychain_in_use() {
            keychain::remove(
                &SystemKeychain,
                &OwnItem::new("zclaude")?,
                &Local::zai_account(root),
            )?;
        }
        let _ = std::fs::remove_file(root.join("zai-credentials.json"));
        let _ = std::fs::remove_file(root.join("zai-profile.json"));
        Ok(())
    }

    /// Node's `writeRouterConfig`: `_readme` first (the default when the value has none), then the
    /// rest, written whole; the shim's launch table is rebuilt on the next launch.
    fn apply_router(&self, value: &Value) -> Result<String> {
        let Some(object) = value.as_object() else {
            return Ok("router table left alone".to_owned());
        };
        let readme = object
            .get("_readme")
            .cloned()
            .or_else(|| RouteTable::default().to_value().get("_readme").cloned())
            .unwrap_or(Value::Null);
        let mut body = Map::new();
        body.insert("_readme".into(), readme);
        body.extend(
            object
                .iter()
                .filter(|(k, _)| *k != "_readme")
                .map(|(k, v)| (k.clone(), v.clone())),
        );
        store::write_json_atomic(&self.home.route_table(), &Value::Object(body), 0o600)
            .map_err(|e| SyncError::local(format!("could not write the route table: {e}")))?;
        self.invalidate_launch_table();
        Ok("router table updated".to_owned())
    }

    fn invalidate_launch_table(&self) {
        for name in ["launch.env", "launch.cmd"] {
            let _ = std::fs::remove_file(self.home.root().join(name));
        }
    }

    fn write_accounts(
        &self,
        active: &str,
        since: Option<&str>,
        pins: &[(String, String)],
    ) -> Result<()> {
        let mut body = Map::new();
        body.insert("active".into(), active.into());
        body.insert("since".into(), since.map_or(Value::Null, Into::into));
        body.insert(
            "pins".into(),
            Value::Object(
                pins.iter()
                    .map(|(d, a)| (d.clone(), Value::String(a.clone())))
                    .collect(),
            ),
        );
        store::write_json_atomic(&self.accounts_path(), &Value::Object(body), 0o600)
            .map_err(|e| SyncError::local(format!("could not write accounts.json: {e}")))?;
        self.invalidate_launch_table();
        Ok(())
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
        let key = real_folder(&dir.display().to_string());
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
