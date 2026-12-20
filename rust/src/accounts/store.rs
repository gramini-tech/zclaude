//! Z.ai keys, one per Z.ai profile, and zclaude's small state files (`state.json`,
//! `renew.json`), written as Node's store.js and renew/state.js do.
//!
//! On macOS the key is a login Keychain item (service `zclaude`, account
//! `zai:<profile directory>`); elsewhere, or when `ZCLAUDE_NO_KEYCHAIN` is set, a
//! 0600 JSON file in the profile's own directory.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::model::env::Env;
use crate::model::paths::Home;
use crate::model::registry::{Profile, Registry};
use crate::model::store;
use serde_json::{Map, Value};

use crate::accounts::clock::Now;
use crate::accounts::fsx::mkdir_private;
use crate::model::keychain::{self, Keychain};

/// A profile's stored Z.ai key. `source` is `keychain` or `file`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZaiKey {
    pub api_key: String,
    pub source: String,
    pub email: String,
    pub user_id: String,
    pub key_name: String,
}

/// The key half of a save or a paste: what the person supplied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GivenKey {
    pub api_key: String,
    pub email: String,
    pub user_id: String,
    pub key_name: String,
    /// `oauth` or `manual`.
    pub source: String,
}

/// Where a profile's Z.ai key lives: its files in the profile's own directory
/// and its Keychain item under that directory's name. Both hang off the
/// directory, which is fixed when the profile is created, so a rename moves nothing.
#[must_use]
pub fn key_home(home: &Home, registry: &Registry, name: &str) -> (String, PathBuf, PathBuf) {
    let root = match registry.get(name).and_then(Profile::dir) {
        Some(dir) => Path::new(dir).parent().map(Path::to_path_buf),
        None => home.profile_root(name).ok(),
    }
    .unwrap_or_else(|| home.root().join("profiles").join(name));
    let dirname = root
        .file_name()
        .map_or_else(|| name.to_owned(), |n| n.to_string_lossy().into_owned());
    (
        format!("zai:{dirname}"),
        root.join("zai-credentials.json"),
        root.join("zai-profile.json"),
    )
}

fn file_credential(file: &Path, meta: &(String, String, String)) -> Option<ZaiKey> {
    let record = json(store::read_json(file))?;
    let api_key = record
        .get("apiKey")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|k| !k.is_empty())?
        .to_owned();
    Some(ZaiKey {
        api_key,
        source: "file".into(),
        email: record
            .get("email")
            .and_then(Value::as_str)
            .unwrap_or(&meta.0)
            .to_owned(),
        user_id: record
            .get("userId")
            .and_then(Value::as_str)
            .unwrap_or(&meta.1)
            .to_owned(),
        key_name: record
            .get("keyName")
            .and_then(Value::as_str)
            .unwrap_or(&meta.2)
            .to_owned(),
    })
}

/// A profile's stored key, `None` when none is stored, an error when the Keychain
/// cannot be read (an SSH session): that is said as such, never taken for "not
/// signed in". The Keychain is the only place macOS keeps it: a file it was never
/// written to is not looked in.
pub fn load_key(
    home: &Home,
    name: &str,
    env: &Env,
    kc: &impl Keychain,
) -> Result<Option<ZaiKey>, String> {
    let registry = crate::accounts::support::registry(home);
    let (account, credentials_file, profile_file) = key_home(home, &registry, name);
    let profile = json(store::read_json(&profile_file)).unwrap_or(Value::Null);
    let field = |key: &str| {
        profile
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    let meta = (field("email"), field("userId"), field("keyName"));
    if !keychain::available(env) {
        return Ok(file_credential(&credentials_file, &meta));
    }
    let secret = crate::model::credentials::read_keychain(kc, "zclaude", &account)
        .map_err(|e| e.to_string())?
        .map(|k| k.trim().to_owned())
        .filter(|k| !k.is_empty());
    Ok(secret.map(|api_key| ZaiKey {
        api_key,
        source: "keychain".into(),
        email: meta.0,
        user_id: meta.1,
        key_name: meta.2,
    }))
}

/// Persist a key. Answers `keychain` or `file`.
pub fn save_key(
    home: &Home,
    registry: &Registry,
    name: &str,
    given: &GivenKey,
    env: &Env,
    kc: &impl Keychain,
    now: Now,
) -> Result<&'static str, SaveError> {
    if given.api_key.is_empty() {
        return Err(SaveError::NoKey);
    }
    let (account, credentials_file, profile_file) = key_home(home, registry, name);
    mkdir_private(home.root())?;
    let location = if keychain::available(env) {
        "keychain"
    } else {
        "file"
    };
    if location == "keychain" {
        let _ = keychain::OwnItem::new("zclaude")
            .and_then(|item| keychain::remove(kc, &item, &account))
            .map_err(|e| e.to_string());
        keychain::OwnItem::new("zclaude")
            .and_then(|item| keychain::write(kc, &item, &account, &given.api_key))
            .map_err(|e| e.to_string())?;
    } else {
        store::write_json_atomic(
            &credentials_file,
            &serde_json::json!({
                "version": 1,
                "apiKey": given.api_key,
                "email": given.email,
                "userId": given.user_id,
                "keyName": given.key_name,
                "createdAt": now.iso(),
            }),
            0o600,
        )?;
    }
    store::write_json_atomic(
        &profile_file,
        &serde_json::json!({
            "version": 1,
            "email": given.email,
            "userId": given.user_id,
            "keyName": given.key_name,
            "source": given.source,
            "location": location,
            "createdAt": now.iso(),
        }),
        0o600,
    )?;
    Ok(location)
}

/// Why a key could not be saved.
#[derive(Debug, thiserror::Error)]
pub enum SaveError {
    #[error("a key is required")]
    NoKey,
    #[error("could not write the key: {0}")]
    Keychain(String),
    #[error("{0}")]
    Io(#[from] io::Error),
}

impl From<String> for SaveError {
    fn from(error: String) -> Self {
        Self::Keychain(error)
    }
}

/// Remove every stored copy of a profile's key. Answers where something was removed.
pub fn delete_key(
    home: &Home,
    registry: &Registry,
    name: &str,
    env: &Env,
    kc: &impl Keychain,
) -> Vec<String> {
    let (account, credentials_file, profile_file) = key_home(home, registry, name);
    let mut removed = Vec::new();
    if keychain::available(env)
        && keychain::OwnItem::new("zclaude")
            .and_then(|item| keychain::remove(kc, &item, &account))
            .map_err(|e| e.to_string())
            .unwrap_or(false)
    {
        removed.push("keychain".to_owned());
    }
    match fs::remove_file(&credentials_file) {
        Ok(()) => removed.push("file".to_owned()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => {
            tracing::warn!(target: "console", "Could not remove {}: {error}", credentials_file.display());
        }
    }
    let _ = fs::remove_file(&profile_file);
    removed
}

/// A key handed in through the environment for a sign-in without a terminal.
#[must_use]
pub fn explicit_zai_key(env: &Env) -> Option<String> {
    env.pick("ZAI_API_KEY").map(str::to_owned)
}

/// The JSON a tolerant read found, or `None` for a missing or unreadable file.
fn json(read: store::Read) -> Option<Value> {
    match read {
        store::Read::Json(value) => Some(value),
        store::Read::Missing | store::Read::Unreadable(_) => None,
    }
}

/// `state.json`, or `{}`.
#[must_use]
pub fn read_state(home: &Home) -> Value {
    json(store::read_json(&home.root().join("state.json"))).unwrap_or(Value::Null)
}

/// Merge a patch into `state.json` (Node's `writeState`: `{...current, ...patch}`).
pub fn patch_state(home: &Home, patch: &Value) -> io::Result<()> {
    mkdir_private(home.root())?;
    let current = read_state(home);
    let mut next = current.as_object().cloned().unwrap_or_default();
    if let Some(given) = patch.as_object() {
        for (key, value) in given {
            next.insert(key.clone(), value.clone());
        }
    }
    store::write_json_atomic(&home.root().join("state.json"), &Value::Object(next), 0o600)
}

/// `renew.json`: what the renewal job did last time and which profiles it gave up on.
#[must_use]
pub fn read_renew_state(home: &Home) -> Map<String, Value> {
    let empty = Map::new();
    let Value::Object(parsed) =
        json(store::read_json(&home.root().join("renew.json"))).unwrap_or(Value::Object(empty))
    else {
        return Map::new();
    };
    let object = |key: &str| {
        parsed
            .get(key)
            .filter(|v| v.is_object())
            .cloned()
            .unwrap_or_else(|| Value::Object(Map::new()))
    };
    let mut out = Map::new();
    out.insert(
        "lastRun".into(),
        parsed.get("lastRun").cloned().unwrap_or(Value::Null),
    );
    out.insert("results".into(), object("results"));
    out.insert("quarantined".into(), object("quarantined"));
    out.insert(
        "rotates".into(),
        parsed
            .get("rotates")
            .filter(|v| v.is_boolean())
            .cloned()
            .unwrap_or(Value::Null),
    );
    out
}

pub fn write_renew_state(home: &Home, state: &Value) -> io::Result<()> {
    store::write_json_atomic(&home.root().join("renew.json"), state, 0o600)
}

/// Forget a profile in the renewal state: it was deleted, or signed in again.
#[must_use]
pub fn without_profile(state: &Value, name: &str) -> Value {
    let mut out = state.clone();
    for section in ["results", "quarantined"] {
        if let Some(entries) = out.get_mut(section).and_then(Value::as_object_mut) {
            let _ = entries.shift_remove(name);
        }
    }
    out
}
