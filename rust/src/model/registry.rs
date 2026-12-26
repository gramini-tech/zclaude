//! `profiles.json`, version 2: every account the router may send work to, one record shape
//! for every provider. A record says which provider it is for and carries that provider's own
//! facts in a typed form; what a provider does with them is the driver's declaration
//! (`providers::driver`), never a `match` in a caller.
//!
//! On disk: `{"version": 2, "profiles": {"<name>": <record>, ...}}`, profiles in JavaScript's
//! key order. A record, in this order:
//!
//! ```json
//! "work": {
//!   "name": "work", "provider": "anthropic", "label": "Work", "createdAt": "2026-12-20T09:00:00.000Z",
//!   "login": { "dir": "/Users/u/.cdeck/profiles/work/home",
//!              "share": { "config": true, "history": false },
//!              "account": { "accountUuid": "a-1", "organizationUuid": "o-1", "email": null,
//!                           "organization": null, "boundAt": null } },
//!   "roles": ["coding"], "lock": { "until": null, "why": "desktop work" }
//! }
//! "glm": { "name": "glm", "provider": "zai", "login": { "dir": "...", "share": {...}, "account": null } }
//! "ml": { "name": "ml", "provider": "local",
//!         "server": { "url": "http://ml.lan:8003", "network": "vpn",
//!                     "model": { "id": "qwen-local", "contextWindow": 131072, "tools": true },
//!                     "standIn": "T4" } }
//! ```
//!
//! Which facts a provider holds comes from its driver: one Claude Code runs on directly (its
//! `launch_env`) holds a [`Login`] with its config directory, a `NoAuth` one holds a [`Server`],
//! a key provider holds neither and carries `endpoint`, `limits` and `headers` alone, with
//! `auth` (`key`, `subscription`, `command`) for the way in it uses and `asked` for what its provider
//! needed to know (a region, a project). `server.standIn` is the
//! tier the model stands in for (`T1` to `T5`; `T4` is haiku work); a model serves that tier and every
//! weaker one, and never more than one above its own table tier (`Tiers::serving`).
//!
//! A version 1 file (no `version`, a local server spelled `vllm`) is converted by [`v1`] on
//! its first read and written back at once.

pub(crate) mod v1;

use std::collections::BTreeMap;
use std::path::Path;

use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::model::js;
use crate::model::paths::canonical_config_dir;
use crate::model::roles::{self, Role};
use crate::model::store::{self, Read};
use crate::model::tiers::Tier;
use crate::providers::{AuthKind, AuthScheme, ProviderId, Way};

pub const REGISTRY_VERSION: u64 = 2;

/// Where a server of the owner's own runs, as a record names it.
pub const NETWORKS: [&str; 4] = ["machine", "lan", "vpn", "internet"];

/// The account a login is bound to. Two bindings are one account when both uuids
/// match; email and organization name are decoration, never compared.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Binding {
    pub account_uuid: String,
    pub organization_uuid: String,
    pub email: Option<String>,
    pub organization: Option<String>,
    pub bound_at: Option<String>,
}

impl Binding {
    /// Node's `bindingFrom` (identity.js:104-114) plus `boundAt`: both uuids or nothing.
    #[must_use]
    pub fn from_value(value: &Value) -> Option<Self> {
        let text = |field: &str| value.get(field).and_then(Value::as_str).map(str::to_owned);
        let account_uuid = text("accountUuid").filter(|s| !s.is_empty())?;
        let organization_uuid = text("organizationUuid").filter(|s| !s.is_empty())?;
        Some(Self {
            account_uuid,
            organization_uuid,
            email: text("email"),
            organization: text("organization"),
            bound_at: text("boundAt"),
        })
    }

    #[must_use]
    pub fn same_account(&self, other: &Self) -> bool {
        self.account_uuid == other.account_uuid && self.organization_uuid == other.organization_uuid
    }

    /// `<accountUuid>/<organizationUuid>`: the key usage and sessions are filed under.
    #[must_use]
    pub fn account_key(&self) -> String {
        format!("{}/{}", self.account_uuid, self.organization_uuid)
    }

    fn to_value(&self) -> Value {
        json!({
            "accountUuid": self.account_uuid,
            "organizationUuid": self.organization_uuid,
            "email": self.email,
            "organization": self.organization,
            "boundAt": self.bound_at,
        })
    }
}

fn deserialize_login<'de, D>(deserializer: D) -> Result<Option<Login>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Value::deserialize(deserializer)?;
    if value.is_null() {
        return Ok(None);
    }
    Ok(Login::from_value(&value))
}

/// What a login of a provider isolated per directory holds: its own config directory, what
/// it borrows from the default setup, and the account it is for. On disk:
/// `{"dir", "share": {"config", "history"}, "account"}`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Login {
    pub dir: String,
    pub share_config: bool,
    pub share_history: bool,
    pub account: Option<Binding>,
}

impl Login {
    /// The `login` object of a record; a flag left out of `share` is on.
    #[must_use]
    pub fn from_value(value: &Value) -> Option<Self> {
        let dir = value.get("dir")?.as_str()?.trim();
        if dir.is_empty() {
            return None;
        }
        let share = value.get("share");
        let on = |flag: &str| share.and_then(|s| s.get(flag)) != Some(&Value::Bool(false));
        Some(Self {
            dir: dir.to_owned(),
            share_config: on("config"),
            share_history: on("history"),
            account: value.get("account").and_then(Binding::from_value),
        })
    }
}

/// The model a server of the owner's own serves.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalModel {
    pub id: String,
    pub context_window: Option<u64>,
    #[serde(default)]
    pub tools: bool,
}

/// A server of the owner's own speaking the Messages API, and the model this profile uses on it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Server {
    pub url: String,
    #[serde(default = "default_network")]
    pub network: String,
    pub model: LocalModel,
    /// The tier the model stands in for; on disk `standIn`.
    #[serde(
        rename = "standIn",
        default = "default_stand_in",
        deserialize_with = "stand_in_from"
    )]
    pub stand_in: Tier,
}

fn stand_in_from<'de, D>(deserializer: D) -> Result<Tier, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let text = String::deserialize(deserializer)?;
    Tier::parse(&text).ok_or_else(|| {
        serde::de::Error::custom(format!(
            "a stand-in is one of T1, T2, T3, T4, T5, not \"{text}\""
        ))
    })
}

fn default_network() -> String {
    "internet".to_owned()
}

/// A server that declares no stand-in serves sonnet work and below.
const fn default_stand_in() -> Tier {
    Tier::T3
}

/// A profile taken out of contention by hand (`cdeck account lock`): the router never
/// sends it work, so the account stays untouched for use elsewhere. Written as
/// `lock: {"until": <ISO-8601 or null>, "why": <text or null>}` and absent when unlocked.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub struct Lock {
    /// When the lock ends; `None` holds until `account unlock`.
    pub until: Option<String>,
    pub why: Option<String>,
}

impl Lock {
    /// A `lock` as the registry or a synced record holds it; `None` for anything that is not an object.
    #[must_use]
    pub fn from_value(value: &Value) -> Option<Self> {
        let object = value.as_object()?;
        let text = |field: &str| object.get(field).and_then(Value::as_str).map(str::to_owned);
        Some(Self {
            until: text("until"),
            why: text("why"),
        })
    }

    #[must_use]
    pub fn to_value(&self) -> Value {
        json!({ "until": self.until, "why": self.why })
    }

    /// When the lock ends, in epoch milliseconds; `None` for one that does not end.
    /// A date that cannot be read holds forever: a lock never lapses by accident.
    #[must_use]
    pub fn until_ms(&self) -> Option<f64> {
        self.until.as_deref().and_then(crate::model::usage::iso_ms)
    }

    /// Whether the lock still holds at `now_ms`.
    #[must_use]
    pub fn holds(&self, now_ms: f64) -> bool {
        self.until_ms().is_none_or(|at| at > now_ms)
    }
}

fn deserialize_lock<'de, D>(deserializer: D) -> Result<Option<Lock>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Value::deserialize(deserializer)?;
    Ok(Lock::from_value(&value))
}

fn deserialize_roles<'de, D>(deserializer: D) -> Result<Vec<Role>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Value::deserialize(deserializer)?;
    Ok(roles::from_value(Some(&value)))
}

fn deserialize_texts<'de, D>(deserializer: D) -> Result<BTreeMap<String, String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Value::deserialize(deserializer)?;
    if value.is_null() {
        return Ok(BTreeMap::new());
    }
    let bad = || serde::de::Error::custom("headers and asked are a name to a string");
    let object = value.as_object().ok_or_else(bad)?;
    let mut out = BTreeMap::new();
    for (name, text) in object {
        out.insert(name.clone(), text.as_str().ok_or_else(bad)?.to_owned());
    }
    Ok(out)
}

/// One account. Exactly one of the typed facts is set, as its driver declares ([`holds`]);
/// the constructors keep it so ([`Profile::check`]).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", bound = "")]
pub struct Profile {
    pub name: String,
    pub provider: ProviderId,
    pub label: Option<String>,
    pub created_at: Option<String>,
    #[serde(default, deserialize_with = "deserialize_login")]
    pub login: Option<Login>,
    pub server: Option<Server>,
    /// The way in it uses, where its provider has more than one.
    #[serde(default)]
    pub auth: Option<Way>,
    /// What the provider needed to know of the account (a region, a project), by name.
    #[serde(default, deserialize_with = "deserialize_texts")]
    pub asked: BTreeMap<String, String>,
    /// Another upstream than the provider's own.
    pub endpoint: Option<String>,
    /// Quotas the owner declared, for a provider with no usage source (an object, kept verbatim).
    pub limits: Option<Map<String, Value>>,
    /// Which account the credential is, when the credential cannot say: Google's key does not
    /// name its project, so the owner states it (`google:<project>`; keys of one project share
    /// their limits and are one account).
    pub identity: Option<String>,
    /// Extra upstream headers, under the drivers' deny-list ([`crate::providers::refused_header`]).
    #[serde(default, deserialize_with = "deserialize_texts")]
    pub headers: BTreeMap<String, String>,
    /// What the router may give it (empty: unassigned, as before roles).
    #[serde(default, deserialize_with = "deserialize_roles")]
    pub roles: Vec<Role>,
    #[serde(default, deserialize_with = "deserialize_lock")]
    pub lock: Option<Lock>,
    /// The harness its sessions run on; none is the usual one for such an account. A choice of
    /// this machine, where a harness is installed or not: it does not sync.
    #[serde(default)]
    pub harness: Option<String>,
}

/// Names to texts as the record writes them.
fn texts_value(texts: &BTreeMap<String, String>) -> Value {
    Value::Object(
        texts
            .iter()
            .map(|(name, text)| (name.clone(), text.clone().into()))
            .collect(),
    )
}

/// What a provider's facts are, from its driver: whether Claude Code runs on one of its
/// accounts directly (so it holds a login with a config directory), and whether it takes no
/// credential (so it holds a server of the owner's own).
#[must_use]
fn holds(provider: ProviderId) -> (bool, bool) {
    let driver = crate::providers::driver(provider);
    (
        driver.launch_env(&Value::Null).is_some(),
        driver
            .auth()
            .first()
            .is_some_and(|scheme| scheme.kind == AuthKind::NoAuth),
    )
}

/// Whether a profile of this provider is a login with a folder of its own.
#[must_use]
pub fn has_login(provider: ProviderId) -> bool {
    holds(provider).0
}

/// A record with nothing set but the provider a record names when it names none.
impl Default for Profile {
    fn default() -> Self {
        Self {
            name: String::new(),
            provider: ProviderId::Anthropic,
            label: None,
            created_at: None,
            login: None,
            server: None,
            auth: None,
            asked: BTreeMap::new(),
            endpoint: None,
            limits: None,
            identity: None,
            headers: BTreeMap::new(),
            roles: Vec::new(),
            lock: None,
            harness: None,
        }
    }
}

impl Profile {
    /// A version 2 record. `name` is the key it is filed under.
    ///
    /// # Errors
    ///
    /// The record is malformed: a field of the wrong shape, or the facts the provider's
    /// scheme requires missing or mixed.
    pub fn from_value(name: &str, entry: &Value) -> Result<Self, String> {
        let mut profile: Self = serde_json::from_value(entry.clone())
            .map_err(|e| format!("not a version 2 record ({e})"))?;
        name.clone_into(&mut profile.name);
        profile.check()?;
        Ok(profile)
    }

    /// The record as written, its fields in order, unset optionals left out.
    #[must_use]
    pub fn to_value(&self) -> Value {
        let mut out = Map::new();
        out.insert("name".into(), self.name.clone().into());
        out.insert("provider".into(), self.provider.as_str().into());
        if let Some(label) = &self.label {
            out.insert("label".into(), label.clone().into());
        }
        if let Some(at) = &self.created_at {
            out.insert("createdAt".into(), at.clone().into());
        }
        if let Some(login) = &self.login {
            out.insert(
                "login".into(),
                json!({
                    "dir": login.dir,
                    "share": { "config": login.share_config, "history": login.share_history },
                    "account": login.account.as_ref().map_or(Value::Null, Binding::to_value),
                }),
            );
        }
        if let Some(server) = &self.server {
            out.insert(
                "server".into(),
                json!({
                    "url": server.url,
                    "network": server.network,
                    "model": {
                        "id": server.model.id,
                        "contextWindow": server.model.context_window,
                        "tools": server.model.tools,
                    },
                    "standIn": server.stand_in.as_str(),
                }),
            );
        }
        if let Some(way) = self.auth {
            out.insert("auth".into(), way.as_str().into());
        }
        if !self.asked.is_empty() {
            out.insert("asked".into(), texts_value(&self.asked));
        }
        if let Some(endpoint) = &self.endpoint {
            out.insert("endpoint".into(), endpoint.clone().into());
        }
        if let Some(limits) = &self.limits {
            out.insert("limits".into(), Value::Object(limits.clone()));
        }
        if let Some(identity) = &self.identity {
            out.insert("identity".into(), identity.clone().into());
        }
        if !self.headers.is_empty() {
            out.insert("headers".into(), texts_value(&self.headers));
        }
        if !self.roles.is_empty() {
            out.insert("roles".into(), roles::to_value(&self.roles));
        }
        if let Some(lock) = &self.lock {
            out.insert("lock".into(), lock.to_value());
        }
        if let Some(harness) = &self.harness {
            out.insert("harness".into(), harness.clone().into());
        }
        Value::Object(out)
    }

    /// Whether the record carries what its provider's scheme requires: a login under its own
    /// directory for a provider isolated per directory, a server with a URL and a model for
    /// one that needs no credential, nothing of either for a key provider, and no reserved
    /// header on any.
    ///
    /// # Errors
    ///
    /// What is wrong, as a sentence.
    pub fn check(&self) -> Result<(), String> {
        let (launches, no_auth) = holds(self.provider);
        match (&self.login, &self.server) {
            (Some(login), None) if launches => {
                if login.dir.trim().is_empty() {
                    return Err(format!("\"{}\" has an empty config directory.", self.name));
                }
            }
            (None, Some(server)) if no_auth => {
                if !(server.url.starts_with("http://") || server.url.starts_with("https://")) {
                    return Err(format!(
                        "\"{}\" needs an http or https server URL.",
                        self.name
                    ));
                }
                if server.model.id.trim().is_empty() {
                    return Err(format!("\"{}\" needs the model it serves.", self.name));
                }
                if !NETWORKS.contains(&server.network.as_str()) {
                    return Err(format!(
                        "\"{}\" names a network that is not one of {}.",
                        self.name,
                        NETWORKS.join(", ")
                    ));
                }
            }
            (None, None) if !launches => {}
            (Some(_), Some(_)) => {
                return Err(format!("\"{}\" is both a login and a server.", self.name));
            }
            _ => {
                return Err(format!(
                    "\"{}\" needs {}.",
                    self.name,
                    if launches {
                        "a config directory"
                    } else {
                        "a server URL and a model"
                    }
                ));
            }
        }
        if let Some(endpoint) = &self.endpoint
            && endpoint.trim().is_empty()
        {
            return Err(format!("\"{}\" has an empty endpoint.", self.name));
        }
        for name in self.headers.keys() {
            if crate::providers::refused_header(name) {
                return Err(format!(
                    "\"{}\": the extra header \"{name}\" is the driver's to set; a profile's headers carry no credential or protocol bit.",
                    self.name
                ));
            }
        }
        Ok(())
    }

    /// Whether it may run a main session: a master or extreme profile, or unassigned (as before roles).
    #[must_use]
    pub fn may_run_session(&self) -> bool {
        self.roles.is_empty() || self.roles.iter().any(|r| r.runs_sessions())
    }

    /// How the account is signed in and kept: its provider's scheme for the way it uses.
    #[must_use]
    pub fn scheme(&self) -> Option<&'static AuthScheme> {
        crate::providers::scheme(self.provider, self.auth)
    }

    /// Whether it is an account that serves models and nothing more: Claude Code does not run on
    /// it (no login), and it is no server of the owner's own.
    #[must_use]
    pub const fn is_model_account(&self) -> bool {
        self.login.is_none() && self.server.is_none()
    }

    /// The canonical config directory of a login.
    #[must_use]
    pub fn dir(&self) -> Option<&str> {
        self.login.as_ref().map(|login| login.dir.as_str())
    }

    /// `(config, history)`: what a login borrows from the default setup.
    #[must_use]
    pub fn share(&self) -> Option<(bool, bool)> {
        self.login
            .as_ref()
            .map(|login| (login.share_config, login.share_history))
    }

    #[must_use]
    pub fn account(&self) -> Option<&Binding> {
        self.login.as_ref().and_then(|login| login.account.as_ref())
    }
}

/// What reading found, with the warnings it printed.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Registry {
    /// In the file's order; written back in JavaScript's property order.
    pub profiles: Vec<Profile>,
}

impl Registry {
    /// Never fails: a missing file is empty, a broken one is empty with a warning, a
    /// malformed record is dropped with a warning. A version 1 file is converted and written
    /// back as version 2 at once, so no later reader converts it again; a failed write-back is a
    /// warning, and the next write converts.
    #[must_use]
    pub fn read(path: &Path, cwd: &Path) -> (Self, Vec<String>) {
        let mut warnings = Vec::new();
        let value = match store::read_json(path) {
            Read::Missing => return (Self::default(), warnings),
            Read::Unreadable(why) => {
                warnings.push(format!(
                    "{} is not valid JSON ({why}); treating it as empty.",
                    path.display()
                ));
                return (Self::default(), warnings);
            }
            Read::Json(value) => value,
        };
        let version = value.get("version").and_then(Value::as_u64);
        let (value, converted) = if version == Some(REGISTRY_VERSION) {
            (value, false)
        } else {
            warnings.push(format!(
                "{} was written in format version {}; converted to version {REGISTRY_VERSION}.",
                path.display(),
                version.map_or_else(|| "none".to_owned(), |v| v.to_string())
            ));
            let (converted, dropped) = v1::convert(&value, cwd);
            for name in dropped {
                warnings.push(format!(
                    "Ignoring malformed profile \"{name}\" in {}.",
                    path.display()
                ));
            }
            (converted, true)
        };
        let mut profiles = Vec::new();
        for (name, entry) in value
            .get("profiles")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
        {
            match Profile::from_value(name, entry) {
                Ok(profile) => profiles.push(profile),
                Err(why) => warnings.push(format!(
                    "Ignoring malformed profile \"{name}\" in {}: {why}",
                    path.display()
                )),
            }
        }
        let registry = Self { profiles };
        if converted && let Err(error) = registry.write(path) {
            warnings.push(format!(
                "{} could not be rewritten as version {REGISTRY_VERSION}: {error}",
                path.display()
            ));
        }
        (registry, warnings)
    }

    #[must_use]
    pub fn get(&self, name: &str) -> Option<&Profile> {
        self.profiles.iter().find(|p| p.name == name)
    }

    /// The file's content as written: `{"version": 2, "profiles": {...}}`.
    #[must_use]
    pub fn to_value(&self) -> Value {
        let mut ordered: Vec<&Profile> = self.profiles.iter().collect();
        // A JavaScript object lists integer-like keys first, ascending, then the
        // rest in insertion order; a profile may be named "2".
        ordered.sort_by_key(|p| js::array_index(&p.name).map_or((1, 0), |n| (0, n)));
        let profiles: Map<String, Value> = ordered
            .iter()
            .map(|p| (p.name.clone(), p.to_value()))
            .collect();
        json!({ "version": REGISTRY_VERSION, "profiles": profiles })
    }

    pub fn write(&self, path: &Path) -> std::io::Result<()> {
        store::write_json_atomic(path, &self.to_value(), 0o600)
    }

    /// Node's `listRegistered`: the profiles by name in `localeCompare` order.
    #[must_use]
    pub fn sorted(&self) -> Vec<&Profile> {
        let mut profiles: Vec<&Profile> = self.profiles.iter().collect();
        profiles.sort_by(|a, b| crate::model::collate::locale_compare(&a.name, &b.name));
        profiles
    }

    /// The names in `listRegistered` order.
    #[must_use]
    pub fn names(&self) -> Vec<String> {
        self.sorted().iter().map(|p| p.name.clone()).collect()
    }

    /// Add or replace a profile from what a client sends `POST profiles`: `name`, `provider`
    /// (anthropic when absent), and the provider's facts. A login: `dir` (the existing
    /// profile's, else `default_dir`, else an error), `share` (`{config, history}`; a flag
    /// left out is on), `account` (a binding; absent or null keeps the existing one's). A
    /// server: `url`, `network`, `model` (`{id, contextWindow, tools}`), `standIn`. Any:
    /// `label`, `auth` (the way in), `asked` (what the provider needed to know), `endpoint`,
    /// `limits` (an object), `headers` (an object, under the deny-list),
    /// `roles`, `lock`. `now` is the clock's ISO time for a new profile's `createdAt`;
    /// `cwd` resolves a relative `dir`. Which account, roles and a lock outlive a re-register
    /// that does not name them.
    pub fn put(
        &mut self,
        entry: &Value,
        now: &str,
        cwd: &Path,
        default_dir: Option<&Path>,
    ) -> Result<Profile, PutError> {
        let name = put_name(entry)?;
        let existing = self.get(&name);
        let provider = put_provider(entry, &name)?;
        let (launches, no_auth) = holds(provider);
        let login = if launches {
            Some(put_login(entry, existing, cwd, default_dir, &name)?)
        } else {
            None
        };
        let server = if no_auth {
            Some(put_server(entry, &name)?)
        } else {
            None
        };
        let limits = put_limits(entry, &name)?;
        let headers = put_texts(entry, "headers", &name)?;
        let auth = put_way(entry, provider, &name)?;
        let asked = put_texts(entry, "asked", &name)?;
        let profile = Profile {
            name,
            provider,
            label: text(entry, "label"),
            created_at: Some(
                existing
                    .and_then(|p| p.created_at.clone())
                    .unwrap_or_else(|| now.to_owned()),
            ),
            login,
            server,
            auth,
            asked,
            endpoint: text(entry, "endpoint"),
            limits,
            identity: text(entry, "identity").or_else(|| existing.and_then(|p| p.identity.clone())),
            headers,
            roles: match entry.get("roles") {
                Some(given) => roles::from_value(Some(given)),
                None => existing.map(|p| p.roles.clone()).unwrap_or_default(),
            },
            lock: match entry.get("lock") {
                Some(given) => Lock::from_value(given),
                None => existing.and_then(|p| p.lock.clone()),
            },
            harness: existing.and_then(|p| p.harness.clone()),
        };
        profile.check().map_err(PutError::Invalid)?;
        self.replace(profile.clone());
        Ok(profile)
    }

    /// Known fields replaced in place: `label`, `share` (merged flag by flag), `account`,
    /// `auth`, `asked`, `endpoint`, `limits`, `headers`, `roles`, `lock`; null takes one away,
    /// anything else is ignored. `Ok(None)`
    /// when there is no such profile.
    pub fn patch(&mut self, name: &str, patch: &Value) -> Result<Option<Profile>, PutError> {
        let Some(current) = self.get(name) else {
            return Ok(None);
        };
        let mut record = current.to_value();
        if let Some(out) = record.as_object_mut()
            && let Some(given) = patch.as_object()
        {
            for (key, value) in given {
                match key.as_str() {
                    "share" | "account" => merge_login(out, &[(key, value)]),
                    "login" => {
                        for field in ["share", "account"] {
                            if let Some(part) = value.get(field) {
                                merge_login(out, &[(field, part)]);
                            }
                        }
                    }
                    "label" | "server" | "auth" | "asked" | "endpoint" | "limits" | "identity"
                    | "headers" | "roles" | "lock" => {
                        if value.is_null() {
                            out.shift_remove(key);
                        } else {
                            out.insert(key.clone(), value.clone());
                        }
                    }
                    _ => {}
                }
            }
        }
        let next = Profile::from_value(name, &record).map_err(PutError::Invalid)?;
        self.replace(next.clone());
        Ok(Some(next))
    }

    /// Lock a profile (or, with `None`, unlock it): the one writer of the field.
    /// `None` when there is no such profile.
    pub fn set_lock(&mut self, name: &str, lock: Option<Lock>) -> Option<Profile> {
        let slot = self.profiles.iter_mut().find(|p| p.name == name)?;
        slot.lock = lock;
        Some(slot.clone())
    }

    /// Set the harness its sessions run on (or, with `None`, the usual one): the one writer of
    /// the field. `None` when there is no such profile.
    pub fn set_harness(&mut self, name: &str, harness: Option<String>) -> Option<Profile> {
        let slot = self.profiles.iter_mut().find(|p| p.name == name)?;
        slot.harness = harness;
        Some(slot.clone())
    }

    /// Node's `removeRegistered`: whether there was one to take away.
    pub fn remove(&mut self, name: &str) -> bool {
        let before = self.profiles.len();
        self.profiles.retain(|p| p.name != name);
        before != self.profiles.len()
    }

    /// Node's `renameRegistered`: only the registry changes; the directory, and
    /// so the Keychain item Claude Code derives from its path, stays where it is.
    /// The renamed profile goes to the end of the file's order, as a deleted key
    /// re-added to a JavaScript object does. `None` when `from` does not exist.
    pub fn rename(&mut self, from: &str, to: &str) -> Option<Profile> {
        let index = self.profiles.iter().position(|p| p.name == from)?;
        let mut renamed = self.profiles.remove(index);
        to.clone_into(&mut renamed.name);
        self.profiles.push(renamed.clone());
        Some(renamed)
    }

    fn replace(&mut self, profile: Profile) {
        match self.profiles.iter_mut().find(|p| p.name == profile.name) {
            Some(slot) => *slot = profile,
            None => self.profiles.push(profile),
        }
    }
}

/// A record's non-empty text field.
fn text(entry: &Value, field: &str) -> Option<String> {
    entry
        .get(field)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn put_name(entry: &Value) -> Result<String, PutError> {
    text(entry, "name").ok_or(PutError::NoName)
}

/// The provider a client names, anthropic when it names none.
fn put_provider(entry: &Value, name: &str) -> Result<ProviderId, PutError> {
    match entry.get("provider").and_then(Value::as_str) {
        None | Some("") => Ok(ProviderId::Anthropic),
        Some(word) => ProviderId::parse(word).ok_or_else(|| {
            PutError::Invalid(format!(
                "\"{name}\": \"{word}\" is not a provider. Use {}, or one `cdeck account providers` lists.",
                ProviderId::BUILT_IN.map(ProviderId::as_str).join(", ")
            ))
        }),
    }
}

/// A login's facts from what a client sends: its directory (the existing profile's, else
/// `default_dir`), what it shares (a flag left out is on) and its account (absent or null
/// keeps the existing one's).
fn put_login(
    entry: &Value,
    existing: Option<&Profile>,
    cwd: &Path,
    default_dir: Option<&Path>,
    name: &str,
) -> Result<Login, PutError> {
    let dir =
        match text(entry, "dir").or_else(|| existing.and_then(Profile::dir).map(str::to_owned)) {
            Some(dir) => dir,
            None => default_dir
                .ok_or(PutError::NoDir)?
                .to_string_lossy()
                .into_owned(),
        };
    let dir = canonical_config_dir(&dir, cwd)
        .map_err(|e| PutError::Invalid(format!("\"{name}\": {e}")))?;
    let share = entry.get("share").filter(|s| s.is_object());
    let on = |field: &str| share.is_none_or(|s| s.get(field) != Some(&Value::Bool(false)));
    let account = match entry.get("account") {
        Some(Value::Null) | None => existing.and_then(Profile::account).cloned(),
        given => given.and_then(Binding::from_value),
    };
    Ok(Login {
        dir,
        share_config: on("config"),
        share_history: on("history"),
        account,
    })
}

/// A server's facts as Node's `sanitizeLocal` read them: an http(s) URL without its trailing
/// slashes, the model with its id, and the fields with a fallback.
fn put_server(entry: &Value, name: &str) -> Result<Server, PutError> {
    let needs = || PutError::Invalid(format!("\"{name}\" needs a server URL and a model."));
    let given = text(entry, "url").ok_or_else(needs)?;
    let url = url::Url::parse(&given)
        .ok()
        .filter(|u| matches!(u.scheme(), "http" | "https"))
        .map(|u| u.to_string())
        .ok_or_else(|| {
            PutError::Invalid(format!(
                "\"{name}\": \"{given}\" is not an http or https URL."
            ))
        })?;
    let url = url.trim_end_matches('/').to_owned();
    let model = entry.get("model");
    let id = model
        .and_then(|m| m.get("id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .ok_or_else(needs)?
        .to_owned();
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // a safe positive integer
    let context_window = model
        .and_then(|m| m.get("contextWindow"))
        .and_then(js::number)
        .filter(|n| is_safe_positive_integer(*n))
        .map(|n| n as u64);
    let pick = |field: &str, allowed: &[&str], fallback: &str| {
        text(entry, field)
            .map(|v| v.to_ascii_lowercase())
            .filter(|v| allowed.contains(&v.as_str()))
            .unwrap_or_else(|| fallback.to_owned())
    };
    Ok(Server {
        url,
        network: pick("network", &NETWORKS, "internet"),
        model: LocalModel {
            id,
            context_window,
            tools: model.and_then(|m| m.get("tools")) == Some(&Value::Bool(true)),
        },
        stand_in: text(entry, "standIn")
            .and_then(|v| Tier::parse(&v))
            .unwrap_or_else(default_stand_in),
    })
}

/// The quotas the owner declared: an object, kept verbatim.
fn put_limits(entry: &Value, name: &str) -> Result<Option<Map<String, Value>>, PutError> {
    match entry.get("limits") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Object(limits)) => Ok(Some(limits.clone())),
        Some(_) => Err(PutError::Invalid(format!(
            "\"{name}\": limits are an object."
        ))),
    }
}

/// Names to texts: the extra upstream headers, or what the provider asked.
fn put_texts(entry: &Value, field: &str, name: &str) -> Result<BTreeMap<String, String>, PutError> {
    match entry.get(field) {
        None | Some(Value::Null) => Ok(BTreeMap::new()),
        Some(given) => serde_json::from_value(given.clone())
            .map_err(|_| PutError::Invalid(format!("\"{name}\": {field} is a name to a string."))),
    }
}

/// The way in a client names, one the provider has.
fn put_way(entry: &Value, provider: ProviderId, name: &str) -> Result<Option<Way>, PutError> {
    let Some(word) = text(entry, "auth") else {
        return Ok(None);
    };
    let schemes = crate::providers::driver(provider).auth();
    Way::parse(&word)
        .filter(|way| {
            schemes
                .iter()
                .any(|s| s.enabled && s.kind.way() == Some(*way))
        })
        .map(Some)
        .ok_or_else(|| {
            PutError::Invalid(format!(
                "\"{name}\": {provider} is not signed in to by \"{word}\"."
            ))
        })
}

/// Replace `share` (flag by flag) and `account` in a record's `login`.
fn merge_login(record: &mut Map<String, Value>, parts: &[(&str, &Value)]) {
    let login = record.entry("login").or_insert_with(|| json!({}));
    let Some(login) = login.as_object_mut() else {
        return;
    };
    for (field, value) in parts {
        if *field == "account" {
            login.insert("account".into(), (*value).clone());
            continue;
        }
        let share = login.entry("share").or_insert_with(|| json!({}));
        if let (Some(share), Some(flags)) = (share.as_object_mut(), value.as_object()) {
            for (flag, on) in flags {
                share.insert(flag.clone(), on.clone());
            }
        }
    }
}

fn is_safe_positive_integer(n: f64) -> bool {
    const MAX_SAFE: f64 = 9_007_199_254_740_991.0;
    n.fract() == 0.0 && n > 0.0 && n <= MAX_SAFE
}

/// Why a profile could not be registered.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PutError {
    #[error("a profile needs a name")]
    NoName,
    #[error("a config directory is required")]
    NoDir,
    #[error("{0}")]
    Invalid(String),
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod lock_tests;
