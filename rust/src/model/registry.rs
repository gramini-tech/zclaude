//! `profiles.json`: the profiles and the account each is bound to, read and
//! written as Node's registry.js does (formats spec 2.1). The sanitiser keeps
//! only known fields, in Node's order, so a file written by either side reads
//! the same on the other and rewrites to the same bytes.

use std::path::Path;

use serde_json::{Map, Value, json};

use crate::model::js;
use crate::model::paths::canonical_config_dir;
use crate::model::roles::{self, Role};
use crate::model::store::{self, Read};

pub const REGISTRY_VERSION: u64 = 1;

/// The Claude class a local model stands in for, smallest first.
pub const CLASS_ORDER: [&str; 4] = ["haiku", "sonnet", "opus", "fable"];
const DEFAULT_EQUIVALENT: &str = "sonnet";
const NETWORKS: [&str; 4] = ["machine", "lan", "vpn", "internet"];

/// The account a profile is for. Two bindings are one account when both uuids
/// match; email and organization name are decoration, never compared.
#[derive(Debug, Clone, PartialEq, Eq)]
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
        let mut out = Map::new();
        out.insert("accountUuid".into(), self.account_uuid.clone().into());
        out.insert(
            "organizationUuid".into(),
            self.organization_uuid.clone().into(),
        );
        out.insert(
            "email".into(),
            self.email.clone().map_or(Value::Null, Value::from),
        );
        out.insert(
            "organization".into(),
            self.organization.clone().map_or(Value::Null, Value::from),
        );
        if let Some(at) = &self.bound_at {
            out.insert("boundAt".into(), at.clone().into());
        }
        Value::Object(out)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Provider {
    Anthropic,
    Zai,
}

impl Provider {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Anthropic => "anthropic",
            Self::Zai => "zai",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalModel {
    pub id: String,
    pub context_window: Option<u64>,
    pub tools: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    /// A Claude Code login (Anthropic or Z.ai) with its own config directory.
    Login {
        provider: Provider,
        dir: String,
        share_config: bool,
        share_history: bool,
        account: Option<Binding>,
    },
    /// A local server speaking the `OpenAI` or Anthropic API (`provider: "vllm"`).
    Local {
        url: String,
        network: String,
        model: LocalModel,
        equivalent: String,
    },
}

/// A profile taken out of contention by hand (`zclaude account lock`): the router never
/// sends it work, so the account stays untouched for use elsewhere. Written as
/// `lock: {"until": <ISO-8601 or null>, "why": <text or null>}` and absent when unlocked.
/// Node's sanitiser does not know the field and drops it when it rewrites the file.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    pub name: String,
    pub kind: Kind,
    pub created_at: Option<String>,
    pub label: Option<String>,
    /// What the router may give it (empty: unassigned, as before roles). Written only when
    /// set, after Node's fields, so a file without roles stays byte for byte Node's; Node
    /// 0.6.7 reads past it (its sanitiser keeps known fields) and drops it when it writes.
    pub roles: Vec<Role>,
    pub lock: Option<Lock>,
}

impl Profile {
    /// Node's `sanitize` (registry.js:85-101); `None` for an entry Node would drop.
    #[must_use]
    pub fn from_value(name: &str, entry: &Value, cwd: &Path) -> Option<Self> {
        let entry = entry.as_object()?;
        let text = |field: &str| entry.get(field).and_then(Value::as_str).map(str::to_owned);
        let kind = match entry.get("provider").and_then(Value::as_str) {
            Some("vllm") => local(entry)?,
            other => {
                let provider = if other == Some("zai") {
                    Provider::Zai
                } else {
                    Provider::Anthropic
                };
                let dir = text("dir").filter(|d| !d.trim().is_empty())?;
                let dir = canonical_config_dir(&dir, cwd).ok()?;
                let share = entry.get("share").filter(|s| s.is_object());
                let on =
                    |field: &str| share.and_then(|s| s.get(field)) != Some(&Value::Bool(false));
                Kind::Login {
                    provider,
                    dir,
                    share_config: on("config"),
                    share_history: on("history"),
                    account: entry.get("account").and_then(Binding::from_value),
                }
            }
        };
        Some(Self {
            name: name.to_owned(),
            kind,
            created_at: text("createdAt"),
            label: text("label"),
            roles: roles::from_value(entry.get("roles")),
            lock: entry.get("lock").and_then(Lock::from_value),
        })
    }

    /// The record as Node writes it: its fields in Node's order, unset optionals left out.
    #[must_use]
    pub fn to_value(&self) -> Value {
        let mut out = Map::new();
        out.insert("name".into(), self.name.clone().into());
        match &self.kind {
            Kind::Login {
                provider,
                dir,
                share_config,
                share_history,
                account,
            } => {
                out.insert("provider".into(), provider.as_str().into());
                out.insert("dir".into(), dir.clone().into());
                out.insert(
                    "share".into(),
                    json!({ "config": share_config, "history": share_history }),
                );
                self.dates_and_label(&mut out);
                out.insert(
                    "account".into(),
                    account.as_ref().map_or(Value::Null, Binding::to_value),
                );
            }
            Kind::Local {
                url,
                network,
                model,
                equivalent,
            } => {
                out.insert("provider".into(), "vllm".into());
                out.insert("dir".into(), Value::Null);
                out.insert("share".into(), json!({ "config": false, "history": false }));
                out.insert("url".into(), url.clone().into());
                out.insert("network".into(), network.clone().into());
                out.insert(
                    "model".into(),
                    json!({ "id": model.id, "contextWindow": model.context_window, "tools": model.tools }),
                );
                out.insert("equivalent".into(), equivalent.clone().into());
                self.dates_and_label(&mut out);
                out.insert("account".into(), Value::Null);
            }
        }
        if !self.roles.is_empty() {
            out.insert("roles".into(), roles::to_value(&self.roles));
        }
        if let Some(lock) = &self.lock {
            out.insert("lock".into(), lock.to_value());
        }
        Value::Object(out)
    }

    /// Whether it may run a main session: a master, or unassigned (as before roles).
    #[must_use]
    pub fn may_run_session(&self) -> bool {
        self.roles.is_empty() || self.roles.contains(&Role::Master)
    }

    fn dates_and_label(&self, out: &mut Map<String, Value>) {
        if let Some(at) = &self.created_at {
            out.insert("createdAt".into(), at.clone().into());
        }
        if let Some(label) = &self.label {
            out.insert("label".into(), label.clone().into());
        }
    }

    /// The login's provider, or `None` for a local model server.
    #[must_use]
    pub fn provider(&self) -> Option<Provider> {
        match &self.kind {
            Kind::Login { provider, .. } => Some(*provider),
            Kind::Local { .. } => None,
        }
    }

    /// The canonical config directory of a login profile.
    #[must_use]
    pub fn dir(&self) -> Option<&str> {
        match &self.kind {
            Kind::Login { dir, .. } => Some(dir),
            Kind::Local { .. } => None,
        }
    }

    /// `(config, history)`: what a login profile borrows from the default setup.
    #[must_use]
    pub fn share(&self) -> Option<(bool, bool)> {
        match &self.kind {
            Kind::Login {
                share_config,
                share_history,
                ..
            } => Some((*share_config, *share_history)),
            Kind::Local { .. } => None,
        }
    }

    /// A local model server (Node's `isLocalServer`): never an account a session runs on.
    #[must_use]
    pub fn is_local(&self) -> bool {
        matches!(self.kind, Kind::Local { .. })
    }

    #[must_use]
    pub fn account(&self) -> Option<&Binding> {
        match &self.kind {
            Kind::Login { account, .. } => account.as_ref(),
            Kind::Local { .. } => None,
        }
    }
}

/// Node's `sanitizeLocal` (registry.js:59-83).
fn local(entry: &Map<String, Value>) -> Option<Kind> {
    let model = entry.get("model")?;
    let id = model
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())?;
    let window = model
        .get("contextWindow")
        .and_then(js::number)
        .filter(|n| is_safe_positive_integer(*n));
    let url = entry
        .get("url")
        .and_then(Value::as_str)
        .filter(|u| u.starts_with("http://") || u.starts_with("https://"))?;
    let mut url = url::Url::parse(url).ok()?.to_string();
    while url.ends_with('/') {
        url.pop();
    }
    let pick = |field: &str, allowed: &[&str], fallback: &str| {
        entry
            .get(field)
            .and_then(Value::as_str)
            .filter(|v| allowed.contains(v))
            .unwrap_or(fallback)
            .to_owned()
    };
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    Some(Kind::Local {
        url,
        network: pick("network", &NETWORKS, "internet"),
        model: LocalModel {
            id: id.to_owned(),
            context_window: window.map(|n| n as u64),
            tools: model.get("tools") == Some(&Value::Bool(true)),
        },
        equivalent: pick("equivalent", &CLASS_ORDER, DEFAULT_EQUIVALENT),
    })
}

fn is_safe_positive_integer(n: f64) -> bool {
    const MAX_SAFE: f64 = 9_007_199_254_740_991.0;
    n.fract() == 0.0 && n > 0.0 && n <= MAX_SAFE
}

/// What reading found, with the warnings Node would print.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Registry {
    /// In the file's order; written back in JavaScript's property order.
    pub profiles: Vec<Profile>,
}

impl Registry {
    /// Never fails: a missing file is empty, a broken one is empty with a warning,
    /// a malformed entry is dropped with a warning (registry.js:104-129).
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
        let mut profiles = Vec::new();
        for (name, entry) in value
            .get("profiles")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
        {
            match Profile::from_value(name, entry, cwd) {
                Some(profile) => profiles.push(profile),
                None => warnings.push(format!(
                    "Ignoring malformed profile \"{name}\" in {}.",
                    path.display()
                )),
            }
        }
        (Self { profiles }, warnings)
    }

    #[must_use]
    pub fn get(&self, name: &str) -> Option<&Profile> {
        self.profiles.iter().find(|p| p.name == name)
    }

    /// The file's content as Node writes it: `{"version": 1, "profiles": {...}}`.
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

    /// The Z.ai profile a route means when it names none: the first by name.
    #[must_use]
    pub fn first_zai(&self) -> Option<&Profile> {
        self.sorted().into_iter().find(|p| {
            matches!(
                p.kind,
                Kind::Login {
                    provider: Provider::Zai,
                    ..
                }
            )
        })
    }

    /// Node's `putRegistered`: add or replace a profile. `entry` is Node's
    /// own argument (`name`, `provider`, `share`, `dir`, `label`, `account`,
    /// `url`, `network`, `model`, `equivalent`), `now` the clock's ISO time
    /// for a profile's `createdAt` when it has none, `default_dir` the
    /// standard layout for a profile created without a `dir`, and `cwd` for a
    /// relative one. Which account a profile is for outlives a re-register
    /// that does not name one.
    pub fn put(
        &mut self,
        entry: &Value,
        now: &str,
        cwd: &Path,
        default_dir: Option<&Path>,
    ) -> Result<Profile, PutError> {
        let name = entry
            .get("name")
            .and_then(Value::as_str)
            .filter(|n| !n.is_empty())
            .ok_or(PutError::NoName)?
            .to_owned();
        let existing = self.get(&name);
        let provider = entry.get("provider").and_then(Value::as_str);
        let mut record = entry.clone();
        if let Some(object) = record.as_object_mut() {
            let created = existing
                .and_then(|p| p.created_at.clone())
                .unwrap_or_else(|| now.to_owned());
            object.insert("createdAt".into(), created.into());
            // A lock outlives a re-register, as which account a profile is for does.
            if !object.contains_key("lock")
                && let Some(lock) = existing.and_then(|p| p.lock.as_ref())
            {
                object.insert("lock".into(), lock.to_value());
            }
            if provider != Some("vllm") {
                let dir = match entry.get("dir").and_then(Value::as_str) {
                    Some(dir) => dir.to_owned(),
                    None => default_dir
                        .ok_or(PutError::NoDir)?
                        .to_string_lossy()
                        .into_owned(),
                };
                object.insert("dir".into(), dir.into());
                let account = match entry.get("account") {
                    Some(Value::Null) | None => existing.and_then(|p| p.account().cloned()),
                    given => given.and_then(Binding::from_value),
                };
                object.insert(
                    "account".into(),
                    account.map_or(Value::Null, |a| a.to_value()),
                );
                let _ = object.shift_remove("url");
                let _ = object.shift_remove("network");
                let _ = object.shift_remove("model");
                let _ = object.shift_remove("equivalent");
            }
            // Roles outlive a re-register that does not name them, as the account does.
            if !object.contains_key("roles")
                && let Some(held) = existing.filter(|p| !p.roles.is_empty())
            {
                object.insert("roles".into(), roles::to_value(&held.roles));
            }
        }
        let profile = Profile::from_value(&name, &record, cwd).ok_or_else(|| {
            PutError::Invalid(format!("\"{name}\" needs a server URL and a model."))
        })?;
        self.replace(profile.clone());
        Ok(profile)
    }

    /// Node's `patchRegistered`: known fields replaced in place, `share` merged
    /// key by key. `None` when there is no such profile.
    pub fn patch(&mut self, name: &str, patch: &Value, cwd: &Path) -> Option<Profile> {
        let current = self.get(name)?;
        let mut record = current.to_value();
        if let (Some(out), Some(given)) = (record.as_object_mut(), patch.as_object()) {
            for (key, value) in given {
                if key == "share" {
                    let share = out
                        .get_mut("share")
                        .and_then(Value::as_object_mut)
                        .filter(|_| value.is_object());
                    if let Some(share) = share
                        && let Some(given) = value.as_object()
                    {
                        for (field, flag) in given {
                            let _ = share.insert(field.clone(), flag.clone());
                        }
                    }
                } else {
                    let _ = out.insert(key.clone(), value.clone());
                }
            }
        }
        let next = Profile::from_value(name, &record, cwd)?;
        self.replace(next.clone());
        Some(next)
    }

    /// Lock a profile (or, with `None`, unlock it): the one writer of the field.
    /// `None` when there is no such profile.
    pub fn set_lock(&mut self, name: &str, lock: Option<Lock>) -> Option<Profile> {
        let slot = self.profiles.iter_mut().find(|p| p.name == name)?;
        slot.lock = lock;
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
mod tests {
    use super::*;

    /// Written by Node's own registry (putRegistered), by rust/goldens/node-writers.mjs.
    const NODE_FILE: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/goldens/model/profiles.json"
    ));

    fn cwd() -> &'static Path {
        Path::new("/")
    }

    #[test]
    fn rewrites_a_node_registry_to_the_same_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("profiles.json");
        std::fs::write(&path, NODE_FILE).unwrap();
        let (registry, warnings) = Registry::read(&path, cwd());
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(registry.profiles.len(), 4);
        registry.write(&path).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), NODE_FILE);
    }

    #[test]
    fn roles_are_kept_written_after_nodes_fields_and_outlive_a_re_register() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("profiles.json");
        std::fs::write(&path, NODE_FILE).unwrap();
        let (mut registry, _) = Registry::read(&path, cwd());
        assert!(
            registry
                .profiles
                .iter()
                .all(|p| p.roles.is_empty() && p.may_run_session()),
            "a Node file has no roles: every profile as before"
        );
        let patched = registry
            .patch(
                "gramini",
                &json!({ "roles": ["coding", "researcher"] }),
                cwd(),
            )
            .unwrap();
        assert_eq!(patched.roles, [Role::Researcher, Role::Coding]);
        assert!(
            !patched.may_run_session(),
            "no master role: never a main session"
        );
        let written = registry.to_value();
        let keys: Vec<&String> = written["profiles"]["gramini"]
            .as_object()
            .unwrap()
            .keys()
            .collect();
        assert_eq!(
            keys.last().map(|k| k.as_str()),
            Some("roles"),
            "after Node's fields"
        );
        let mut copy = registry.clone();
        let cleared = registry
            .patch("gramini", &json!({ "roles": [] }), cwd())
            .unwrap();
        assert_eq!(cleared.roles, []);
        registry.write(&path).unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            NODE_FILE,
            "cleared: Node's bytes again"
        );
        let dir_of = copy.get("gramini").unwrap().dir().unwrap().to_owned();
        let again = copy
            .put(
                &json!({ "name": "gramini", "dir": dir_of }),
                "t",
                cwd(),
                None,
            )
            .unwrap();
        assert_eq!(
            again.roles,
            [Role::Researcher, Role::Coding],
            "kept across a re-register"
        );
    }

    #[test]
    fn sanitises_as_node_does() {
        let raw = json!({
            "version": 7,
            "profiles": {
                "work": { "dir": "/a/b/../c/", "share": { "config": "no" }, "extra": 1,
                          "account": { "accountUuid": "a", "email": "x" } },
                "nodir": { "provider": "anthropic" },
                "srv": { "provider": "vllm", "url": "http://h:1/", "model": { "id": " m ", "contextWindow": "4096" },
                         "network": "moon", "equivalent": "giant" },
                "badurl": { "provider": "vllm", "url": "ftp://h", "model": { "id": "m" } },
                "10": { "dir": "/ten" },
                "2": { "dir": "/two" }
            }
        });
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("profiles.json");
        store::write_json_atomic(&path, &raw, 0o600).unwrap();
        let (registry, warnings) = Registry::read(&path, cwd());
        assert_eq!(warnings.len(), 2, "nodir and badurl dropped: {warnings:?}");
        let work = registry.get("work").unwrap();
        let Kind::Login {
            dir,
            share_config,
            share_history,
            account,
            provider,
        } = &work.kind
        else {
            panic!()
        };
        assert_eq!(dir, "/a/c");
        assert!(
            *share_config && *share_history,
            "only a literal false turns sharing off"
        );
        assert_eq!(*account, None, "one uuid is no binding");
        assert_eq!(*provider, Provider::Anthropic);
        let Kind::Local {
            url,
            network,
            model,
            equivalent,
        } = &registry.get("srv").unwrap().kind
        else {
            panic!()
        };
        assert_eq!(
            (url.as_str(), network.as_str(), equivalent.as_str()),
            ("http://h:1", "internet", "sonnet")
        );
        assert_eq!(
            model,
            &LocalModel {
                id: "m".into(),
                context_window: Some(4096),
                tools: false
            }
        );
        let names: Vec<_> = registry.to_value()["profiles"]
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect();
        assert_eq!(
            names,
            ["2", "10", "work", "srv"],
            "integer-like names first, as JavaScript orders them"
        );
    }

    #[test]
    fn reads_a_missing_or_broken_file_as_empty() {
        let dir = tempfile::tempdir().unwrap();
        let (empty, warnings) = Registry::read(&dir.path().join("none.json"), cwd());
        assert!(empty.profiles.is_empty() && warnings.is_empty());
        let broken = dir.path().join("broken.json");
        std::fs::write(&broken, "{").unwrap();
        let (empty, warnings) = Registry::read(&broken, cwd());
        assert_eq!(empty.profiles, []);
        assert_eq!(warnings.len(), 1);
    }

    #[test]
    fn compares_accounts_by_both_uuids_only() {
        let a = Binding::from_value(
            &json!({"accountUuid": "u", "organizationUuid": "o", "email": "x"}),
        )
        .unwrap();
        let b = Binding::from_value(
            &json!({"accountUuid": "u", "organizationUuid": "o", "email": "y"}),
        )
        .unwrap();
        let c = Binding::from_value(
            &json!({"accountUuid": "u", "organizationUuid": "o2", "email": "x"}),
        )
        .unwrap();
        assert!(a.same_account(&b), "email is decoration");
        assert!(
            !a.same_account(&c),
            "same person, other organization: another account"
        );
        assert_eq!(a.account_key(), "u/o");
    }

    #[test]
    fn lists_names_as_locale_compare_does() {
        // What Node's ["a-b", "a.b", "a_b", "B", "a", "10", "9"].sort((a, b) => a.localeCompare(b)) prints.
        let mut names = ["a-b", "a.b", "a_b", "B", "a", "10", "9"];
        names.sort_by(|a, b| crate::model::collate::locale_compare(a, b));
        assert_eq!(names, ["10", "9", "a", "a_b", "a-b", "a.b", "B"]);
    }

    #[test]
    fn put_patch_remove_and_rename_as_node_does() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("profiles.json");
        std::fs::write(&path, NODE_FILE).unwrap();
        let (mut registry, _) = Registry::read(&path, cwd());
        let entry =
            json!({ "name": "new", "provider": "zai", "label": "GLM", "dir": "/n/new/home" });
        let made = registry
            .put(&entry, "2026-12-20T10:00:00.000Z", cwd(), None)
            .unwrap();
        assert_eq!(made.created_at.as_deref(), Some("2026-12-20T10:00:00.000Z"));
        let again = registry
            .put(
                &json!({ "name": "new", "provider": "zai", "dir": "/n/new/home" }),
                "2026-12-21T00:00:00.000Z",
                cwd(),
                None,
            )
            .unwrap();
        assert_eq!(
            again.created_at.as_deref(),
            Some("2026-12-20T10:00:00.000Z"),
            "createdAt is kept"
        );
        assert_eq!(
            again.label, None,
            "a re-register without a label has none, as Node's spread"
        );
        let local = json!({ "name": "srv", "provider": "vllm" });
        assert_eq!(
            registry.put(&local, "", cwd(), None).unwrap_err(),
            PutError::Invalid("\"srv\" needs a server URL and a model.".into())
        );
        let patched = registry.patch("chinese", &json!({ "account": { "accountUuid": "a", "organizationUuid": "o", "boundAt": "t" } }), cwd()).unwrap();
        assert_eq!(
            patched.account().map(Binding::account_key).as_deref(),
            Some("a/o")
        );
        assert!(registry.remove("chinese"));
        assert!(!registry.remove("chinese"));
        let renamed = registry.rename("gramini", "gram").unwrap();
        assert_eq!(renamed.name, "gram");
        assert!(registry.rename("gramini", "x").is_none());
        assert_eq!(registry.names(), ["2", "gram", "ml", "new"]);
    }
}

#[cfg(test)]
mod lock_tests {
    use super::*;

    const NODE_FILE: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/goldens/model/profiles.json"
    ));

    fn read(path: &Path) -> Registry {
        Registry::read(path, Path::new("/")).0
    }

    #[test]
    fn a_lock_round_trips_through_a_registry_node_wrote_and_unlocking_restores_its_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("profiles.json");
        std::fs::write(&path, NODE_FILE).unwrap();
        let mut registry = read(&path);
        assert!(registry.profiles.iter().all(|p| p.lock.is_none()));
        let lock = Lock {
            until: Some("2026-12-21T18:00:00.000Z".into()),
            why: Some("desktop work".into()),
        };
        for name in ["gramini", "chinese", "ml"] {
            assert!(registry.set_lock(name, Some(lock.clone())).is_some());
        }
        registry.write(&path).unwrap();
        let written: Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(
            written["profiles"]["gramini"]["lock"],
            json!({ "until": "2026-12-21T18:00:00.000Z", "why": "desktop work" })
        );
        assert!(
            written["profiles"]["2"].get("lock").is_none(),
            "absent when unlocked"
        );
        let again = read(&path);
        for name in ["gramini", "chinese", "ml"] {
            assert_eq!(again.get(name).unwrap().lock, Some(lock.clone()), "{name}");
        }
        assert_eq!(
            again.get("gramini").unwrap().account(),
            registry.get("gramini").unwrap().account(),
            "the rest of the record is untouched"
        );
        let mut unlocked = again;
        for name in ["gramini", "chinese", "ml"] {
            unlocked.set_lock(name, None);
        }
        unlocked.write(&path).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), NODE_FILE);
        assert!(registry.set_lock("nope", None).is_none());
    }

    #[test]
    fn a_lock_survives_a_re_register_a_rename_and_a_patch() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("profiles.json");
        std::fs::write(&path, NODE_FILE).unwrap();
        let mut registry = read(&path);
        registry.set_lock("chinese", Some(Lock::default()));
        registry
            .put(
                &json!({ "name": "chinese", "provider": "zai", "dir": "/Users/u/.zclaude/profiles/chinese/home" }),
                "2026-12-21T00:00:00.000Z",
                Path::new("/"),
                None,
            )
            .unwrap();
        assert_eq!(registry.get("chinese").unwrap().lock, Some(Lock::default()));
        registry.patch("chinese", &json!({ "label": "GLM 2" }), Path::new("/"));
        assert!(registry.get("chinese").unwrap().lock.is_some());
        let renamed = registry.rename("chinese", "glm").unwrap();
        assert_eq!(renamed.lock, Some(Lock::default()));
        registry.patch("glm", &json!({ "lock": null }), Path::new("/"));
        assert_eq!(registry.get("glm").unwrap().lock, None);
    }

    #[test]
    fn a_lock_holds_until_its_end_and_forever_without_one() {
        let at = |iso: &str| Lock {
            until: Some(iso.into()),
            why: None,
        };
        let end = crate::model::usage::iso_ms("2026-12-21T18:00:00.000Z").unwrap();
        assert!(at("2026-12-21T18:00:00.000Z").holds(end - 1.0));
        assert!(!at("2026-12-21T18:00:00.000Z").holds(end));
        assert!(Lock::default().holds(f64::MAX));
        assert!(
            at("not a date").holds(end),
            "an unreadable end never lapses by accident"
        );
    }

    #[test]
    fn a_lock_that_is_not_an_object_is_no_lock() {
        let profile = |lock: Value| {
            Profile::from_value("w", &json!({ "dir": "/d", "lock": lock }), Path::new("/")).unwrap()
        };
        assert_eq!(profile(json!(true)).lock, None);
        assert_eq!(profile(Value::Null).lock, None);
        assert_eq!(profile(json!({})).lock, Some(Lock::default()));
        assert_eq!(
            profile(json!({ "until": 5, "why": "x" })).lock,
            Some(Lock {
                until: None,
                why: Some("x".into())
            })
        );
    }
}
