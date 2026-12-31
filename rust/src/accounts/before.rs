//! What cdeck kept on each machine by itself before its machines had a store in common: keys and
//! sign-ins, in the system's secure store or in files of their own. They are read once into the
//! store. The old ones stay where they are, so that the version before finds them again.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::oauth::login::Login;
use super::servers;
use super::store::{ApiKey, patch_state, read_state};
use super::support;
use crate::fleet::entries::{self, Key, Kind, NEVER};
use crate::fleet::store::Store;
use crate::model::credentials::credential_account;
use crate::model::env::Env;
use crate::model::keychain::{self, Keychain, OwnItem};
use crate::model::paths::Home;
use crate::model::registry::{Profile, Registry};
use crate::model::store;
use crate::model::time::now_ms;
use crate::providers::{AuthKind, ProviderId};

/// The field of `state.json` that says it was done.
const DONE: &str = "takenOver";

/// The folder of a profile, by whose name its secrets were kept.
#[must_use]
pub fn key_home(home: &Home, registry: &Registry, name: &str) -> PathBuf {
    let own = || home.profile_root(name).ok();
    let root = match registry.get(name).and_then(Profile::dir) {
        Some(dir) => Path::new(dir).parent().map(Path::to_path_buf),
        None => own(),
    };
    root.unwrap_or_else(|| home.root().join("profiles").join(name))
}

/// What a key was kept as in the secure store, of whichever provider it was.
#[must_use]
pub fn key_account(root: &Path) -> String {
    kept_as("zai", root)
}

fn kept_as(what: &str, root: &Path) -> String {
    let name = root.file_name().unwrap_or_default().to_string_lossy();
    format!("{what}:{name}")
}

fn json_of(file: &Path) -> Option<Value> {
    match store::read_json(file) {
        store::Read::Json(value) => Some(value),
        store::Read::Missing | store::Read::Unreadable(_) => None,
    }
}

fn text(of: &Value, name: &str) -> String {
    let text = of.get(name).and_then(Value::as_str);
    text.unwrap_or_default().trim().to_owned()
}

/// What is read, and the account that the system's store knows this person by.
struct Old<'a, K> {
    home: &'a Home,
    env: &'a Env,
    kc: &'a K,
}

impl<K: Keychain> Old<'_, K> {
    /// The item of the secure store; `None` where there is none, or no such store.
    fn item(&self, service: &str, account: &str) -> Result<Option<String>, String> {
        if !self.kc.is_there(self.env) {
            return Ok(None);
        }
        let item = OwnItem::new(service).map_err(|why| why.to_string())?;
        let found = keychain::read(self.kc, &item, account).map_err(|why| why.to_string())?;
        let found = found.map(|text| text.trim().to_owned());
        Ok(found.filter(|text| !text.is_empty()))
    }

    fn key(&self, root: &Path) -> Result<Option<Value>, String> {
        let of_file = json_of(&root.join("zai-credentials.json")).unwrap_or_default();
        let about = json_of(&root.join("zai-profile.json")).unwrap_or_default();
        let in_store = self.item("cdeck", &key_account(root))?;
        let api_key = in_store.unwrap_or_else(|| text(&of_file, "apiKey"));
        if api_key.is_empty() {
            return Ok(None);
        }
        let about = if about.is_null() { of_file } else { about };
        let source = text(&about, "source");
        let key = ApiKey {
            api_key,
            email: text(&about, "email"),
            user_id: text(&about, "userId"),
            key_name: text(&about, "keyName"),
            source: if source.is_empty() {
                "manual".to_owned()
            } else {
                source
            },
        };
        serde_json::to_value(key)
            .map(Some)
            .map_err(|why| why.to_string())
    }

    /// The sign-in kept as `account`, or in `file`. One that is not read is one the person has to
    /// make again.
    fn login(&self, account: &str, file: &Path) -> Result<Option<Value>, String> {
        let in_store = self.item("cdeck", account)?;
        let in_store = in_store.and_then(|text| serde_json::from_str(&text).ok());
        Ok(in_store.or_else(|| json_of(file)))
    }
}

fn of_profile<K: Keychain>(old: &Old<'_, K>, registry: &Registry, profile: &Profile) -> Found {
    let name = &*profile.name;
    let root = key_home(old.home, registry, name);
    match profile.scheme().map(|scheme| scheme.kind) {
        Some(AuthKind::MintedKey | AuthKind::ApiKey) => {
            Ok(old.key(&root)?.map(|key| (Kind::ApiKey.of(name), key)))
        }
        // Claude Code's own: [`super::own_logins`] takes it over, when no window uses it.
        Some(AuthKind::SubscriptionOAuth) if profile.provider != ProviderId::Anthropic => {
            let file = root.join("oauth-login.json");
            let grant = old.login(&kept_as("oauth", &root), &file)?;
            let grant = grant.filter(|grant| Login::of(grant).is_ok());
            Ok(grant.map(|grant| (Kind::Login.of(name), signed_in(grant))))
        }
        _ => Ok(None),
    }
}

/// The addresses of the servers in the person's own list.
fn addresses(home: &Home) -> Vec<String> {
    let list = json_of(&home.root().join("mcp.json")).unwrap_or_default();
    let servers = list.get("mcpServers").and_then(Value::as_object);
    let servers = servers.into_iter().flat_map(|servers| servers.values());
    let url = |server: &Value| Some(text(server, "url")).filter(|url| !url.is_empty());
    servers.filter_map(url).collect()
}

fn of_server<K: Keychain>(old: &Old<'_, K>, url: &str) -> Found {
    let key = servers::kept_at(url);
    let file = old
        .home
        .root()
        .join("mcp")
        .join(format!("{}.json", key.name));
    let grant = old.login(&format!("mcp:{}", key.name), &file)?;
    Ok(grant.map(|grant| (key, signed_in(grant))))
}

/// The sign-in to Google Drive that sync had, with the program it was given to.
fn google<K: Keychain>(old: &Old<'_, K>) -> Found {
    let at = old.home.root().join("sync");
    let in_store = old.item("cdeck-sync-google", &credential_account(old.env))?;
    let of_file = json_of(&at.join("secrets.json")).unwrap_or_default();
    let refresh_token = in_store.unwrap_or_else(|| text(&of_file, "google"));
    let client = json_of(&at.join("google-oauth.json"));
    let client = client.and_then(|mut kept| Some(kept.get_mut("config")?.take()));
    let Some(client) = client.filter(|_| !refresh_token.is_empty()) else {
        return Ok(None);
    };
    let state = json_of(&at.join("state.json")).unwrap_or_default();
    let value = json!({
        "refreshToken": refresh_token,
        "client": client,
        "email": text(&state, "email"),
    });
    Ok(Some((Kind::Google.alone(), value)))
}
/// An entry of the store, where there is something for it.
type Found = Result<Option<(Key, Value)>, String>;

/// A sign-in from before as one of the store: nobody knows how old it is, so it is renewed soon.
fn signed_in(grant: Value) -> Value {
    let ends = grant.get("expiresAtMs").and_then(Value::as_i64);
    json!(entries::Login {
        grant,
        until_ms: ends.unwrap_or(NEVER),
        from_ms: 0,
        sign_in: now_ms(),
        renewed: 0,
        claim: None,
        came_by: None,
        ended: None,
    })
}

/// Read all of it into the store, once: what the store has, or had, stays as it is there.
///
/// # Errors
///
/// The secure store shuts this program out, or the fleet's was not written: it is tried again.
pub fn take_over(home: &Home, env: &Env, kc: &impl Keychain) -> Result<(), String> {
    if read_state(home).get(DONE).is_some() {
        return Ok(());
    }
    let old = Old { home, env, kc };
    let registry = support::registry(home);
    let of_profiles = registry
        .profiles
        .iter()
        .map(|p| of_profile(&old, &registry, p));
    let servers = addresses(home);
    let of_servers = servers.iter().map(|url| of_server(&old, url));
    let found = of_profiles.chain(of_servers).chain([google(&old)]);
    let found: Vec<_> = found.collect::<Result<_, _>>()?;
    let fleet = Store::of(home).map_err(|why| why.to_string())?;
    let taken = fleet.change(|entries| {
        let is_new = |(key, _): &(Key, Value)| !entries.0.contains_key(key);
        let found = found.into_iter().flatten().filter(is_new);
        found.map(|(key, value)| (key, Some(value))).collect()
    });
    taken.map_err(|why| why.to_string())?;
    let (left, names) = super::own_logins::of(&registry);
    let done = json!({ DONE: now_ms(), left: names });
    patch_state(home, &done).map_err(|why| why.to_string())
}

#[cfg(test)]
#[path = "before_tests.rs"]
mod tests;
