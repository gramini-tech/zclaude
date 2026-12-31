//! A key account's API key (Z.ai's, Google's), which the fleet's store keeps under the account's
//! name for all its machines; and this machine's own small `state.json`.

use std::io;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::accounts::fsx::mkdir_private;
use crate::fleet::entries::Kind;
use crate::fleet::store as fleet;
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::model::store;

/// The key, and what is known of the account that it is from.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ApiKey {
    pub api_key: String,
    pub email: String,
    pub user_id: String,
    pub key_name: String,
    /// `oauth` or `manual`.
    pub source: String,
}

impl std::fmt::Debug for ApiKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ApiKey({}, {})", self.key_name, self.source)
    }
}

/// The key of the account `name`; `None` where it has none.
///
/// # Errors
///
/// The store does not open: that is never taken for "not signed in".
pub fn load_key(home: &Home, name: &str) -> Result<Option<ApiKey>, String> {
    let held = fleet::now(home).map_err(|why| why.to_string())?;
    let key: Option<ApiKey> = held.entries.get(&Kind::ApiKey.of(name));
    Ok(key.inspect(|key| crate::model::logger::keep_out(&key.api_key)))
}

/// Keep a key.
///
/// # Errors
///
/// There is none in `given`, or the store was not written.
pub fn save_key(home: &Home, name: &str, given: &ApiKey) -> Result<(), String> {
    if given.api_key.is_empty() {
        return Err("a key is required".to_owned());
    }
    let value = serde_json::to_value(given).map_err(|why| why.to_string())?;
    let done = fleet::put(home, Kind::ApiKey.of(name), Some(value));
    done.map(|_| ()).map_err(|why| why.to_string())
}

#[cfg(test)]
impl ApiKey {
    /// A test's.
    #[must_use]
    pub fn made_up(key: &str) -> Self {
        Self {
            api_key: key.to_owned(),
            ..Self::default()
        }
    }
}

/// A key handed in through the environment for a sign-in without a terminal.
#[must_use]
pub fn explicit_zai_key(env: &Env) -> Option<String> {
    env.pick("ZAI_API_KEY").map(str::to_owned)
}

/// `state.json`, or `{}`.
#[must_use]
pub fn read_state(home: &Home) -> Value {
    match store::read_json(&home.root().join("state.json")) {
        store::Read::Json(value) => value,
        store::Read::Missing | store::Read::Unreadable(_) => Value::Null,
    }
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
