//! A key profile's API key (Z.ai's, Google's; one per profile), and cdeck's small state files
//! (`state.json`, `renew.json`), written as Node's store.js and renew/state.js do.
//!
//! The key is an item of the machine's secure store (service `cdeck`; the macOS Keychain,
//! Linux's Secret Service, the Windows Credential Manager: `model::keychain`); where there is
//! none, a 0600 JSON file in the profile's own directory. A read looks in the store, then in the
//! file a run without a store wrote.
//!
//! Historical names, kept because renaming them would orphan live items: the Keychain account is
//! `zai:<profile directory>` for a key of any provider (Z.ai was the first key provider), and the
//! files are `zai-credentials.json` and `zai-profile.json`. [`key_account`] and [`key_home`] are
//! the only places that spell them; nothing else says "zai" about a key.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::model::env::Env;
use crate::model::paths::Home;
use crate::model::registry::{Profile, Registry};
use crate::model::store;
use serde_json::Value;

use crate::accounts::clock::Now;
use crate::accounts::fsx::mkdir_private;
use crate::model::keychain::{self, Keychain};

/// A profile's stored key. `source` is `keychain` or `file`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredKey {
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

/// Where a profile's key lives: the profile's own directory (fixed when the profile is created,
/// so a rename moves nothing; a profile with no login of its own has `profiles/<name>`), its item
/// in the secure store under that directory's name, `zai-credentials.json` there while there is
/// no store, and `zai-profile.json` beside either. Answers the directory and the profile file.
#[must_use]
pub fn key_home(home: &Home, registry: &Registry, name: &str) -> (PathBuf, PathBuf) {
    let root = match registry.get(name).and_then(Profile::dir) {
        Some(dir) => Path::new(dir).parent().map(Path::to_path_buf),
        None => home.profile_root(name).ok(),
    }
    .unwrap_or_else(|| home.root().join("profiles").join(name));
    (root.clone(), root.join("zai-profile.json"))
}

/// The account a profile directory's item is kept under: `zai:<directory name>` for every
/// provider (see the module's note on the historical name).
#[must_use]
pub fn key_account(root: &Path) -> String {
    let dirname = root
        .file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    format!("zai:{dirname}")
}

/// The file a profile's key is written to where there is no secure store.
#[must_use]
pub fn credentials_file(root: &Path) -> PathBuf {
    root.join("zai-credentials.json")
}

/// The API key kept in a profile directory and where it was found (`keychain`, the secure
/// store, or `file`): the store first, where `None` means none and an error means the store
/// refused (that is never taken for "not signed in"), then the file a run without a store wrote.
/// The one reader of a key: `account list`, sync and the router all come here.
pub fn key_at(
    root: &Path,
    env: &Env,
    kc: &impl Keychain,
) -> Result<Option<(String, &'static str)>, String> {
    if keychain::available(env) {
        let account = key_account(root);
        let found = keychain::OwnItem::new("cdeck")
            .and_then(|item| keychain::read(kc, &item, &account))
            .map_err(|e| e.to_string())?;
        if let Some(api_key) = found.map(|k| k.trim().to_owned()).filter(|k| !k.is_empty()) {
            return Ok(Some((api_key, "keychain")));
        }
    }
    let from_file = store::read_json(&credentials_file(root));
    match json(from_file) {
        Some(record) => match record
            .get("apiKey")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|k| !k.is_empty())
        {
            Some(api_key) => {
                crate::model::logger::keep_out(api_key);
                Ok(Some((api_key.to_owned(), "file")))
            }
            None => Ok(None),
        },
        None => Ok(None),
    }
}

/// A profile's stored key, `None` when none is stored, an error when the secure store
/// cannot be read (an SSH session, a locked keyring): that is said as such, never taken for
/// "not signed in".
pub fn load_key(
    home: &Home,
    name: &str,
    env: &Env,
    kc: &impl Keychain,
) -> Result<Option<StoredKey>, String> {
    let registry = crate::accounts::support::registry(home);
    let (root, profile_file) = key_home(home, &registry, name);
    let profile = json(store::read_json(&profile_file)).unwrap_or(Value::Null);
    let field = |key: &str| {
        profile
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    let (email, user_id, key_name) = (field("email"), field("userId"), field("keyName"));
    let Some((api_key, source)) = key_at(&root, env, kc)? else {
        return Ok(None);
    };
    let file = source == "file";
    let record = if file {
        json(store::read_json(&credentials_file(&root))).unwrap_or(Value::Null)
    } else {
        Value::Null
    };
    let detail = |key: &str, fallback: &str| {
        if file {
            record
                .get(key)
                .and_then(Value::as_str)
                .unwrap_or(fallback)
                .to_owned()
        } else {
            fallback.to_owned()
        }
    };
    Ok(Some(StoredKey {
        api_key,
        source: source.to_owned(),
        email: detail("email", &email),
        user_id: detail("userId", &user_id),
        key_name: detail("keyName", &key_name),
    }))
}

/// Put a key in the secure store when there is one, making it the key's one home (the file a
/// run without a store wrote goes); else in the profile's file.
fn put_key(
    root: &Path,
    api_key: &str,
    env: &Env,
    kc: &impl Keychain,
    file_value: &serde_json::Value,
) -> Result<&'static str, SaveError> {
    let file = credentials_file(root);
    if keychain::available(env) {
        let account = key_account(root);
        keychain::OwnItem::new("cdeck")
            .and_then(|item| keychain::write(kc, &item, &account, api_key))
            .map_err(|e| e.to_string())?;
        let _ = fs::remove_file(&file);
        return Ok("keychain");
    }
    store::write_json_atomic(&file, file_value, 0o600)?;
    Ok("file")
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
    let (root, profile_file) = key_home(home, registry, name);
    mkdir_private(home.root())?;
    let credentials = serde_json::json!({
        "version": 1,
        "apiKey": given.api_key,
        "email": given.email,
        "userId": given.user_id,
        "keyName": given.key_name,
        "createdAt": now.iso(),
    });
    let location = put_key(&root, &given.api_key, env, kc, &credentials)?;
    crate::accounts::access::forget(&root);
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
    let (root, profile_file) = key_home(home, registry, name);
    crate::accounts::access::forget(&root);
    let mut removed = Vec::new();
    if keychain::available(env)
        && keychain::OwnItem::new("cdeck")
            .and_then(|item| keychain::remove(kc, &item, &key_account(&root)))
            .map_err(|e| e.to_string())
            .unwrap_or(false)
    {
        removed.push("keychain".to_owned());
    }
    let credentials_file = credentials_file(&root);
    match fs::remove_file(&credentials_file) {
        Ok(()) => removed.push("file".to_owned()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => {
            tracing::warn!(target: "console", "Could not remove {}: {error}", credentials_file.display());
        }
    }
    let _ = fs::remove_file(&profile_file);
    // A profile that holds only a key (Google) has no other file in its directory; one with a
    // login keeps its config directory, and the removal of a non-empty directory just fails.
    let _ = fs::remove_dir(&root);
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
