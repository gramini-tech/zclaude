//! `profiles.json`: the profiles and the account each is bound to, read and
//! written as Node's registry.js does (formats spec 2.1). The sanitiser keeps
//! only known fields, in Node's order, so a file written by either side reads
//! the same on the other and rewrites to the same bytes.

use std::path::Path;

use serde_json::{Map, Value, json};

use crate::paths::canonical_config_dir;
use crate::store::{self, Read};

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    pub name: String,
    pub kind: Kind,
    pub created_at: Option<String>,
    pub label: Option<String>,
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
        Value::Object(out)
    }

    fn dates_and_label(&self, out: &mut Map<String, Value>) {
        if let Some(at) = &self.created_at {
            out.insert("createdAt".into(), at.clone().into());
        }
        if let Some(label) = &self.label {
            out.insert("label".into(), label.clone().into());
        }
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
        .and_then(js_number)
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

/// JavaScript's `Number(value)` for the shapes a JSON file can hold.
fn js_number(value: &Value) -> Option<f64> {
    match value {
        Value::Number(n) => n.as_f64(),
        Value::String(s) if s.trim().is_empty() => Some(0.0),
        Value::String(s) => s.trim().parse().ok(),
        Value::Bool(b) => Some(f64::from(u8::from(*b))),
        Value::Null => Some(0.0),
        _ => None,
    }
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
        ordered.sort_by_key(|p| array_index(&p.name).map_or((1, 0), |n| (0, n)));
        let profiles: Map<String, Value> = ordered
            .iter()
            .map(|p| (p.name.clone(), p.to_value()))
            .collect();
        json!({ "version": REGISTRY_VERSION, "profiles": profiles })
    }

    pub fn write(&self, path: &Path) -> std::io::Result<()> {
        store::write_json_atomic(path, &self.to_value(), 0o600)
    }
}

/// A key JavaScript treats as an array index: canonical decimal below 2^32 - 1.
fn array_index(key: &str) -> Option<u64> {
    let n: u64 = key.parse().ok()?;
    (n.to_string() == key && n < u64::from(u32::MAX)).then_some(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Written by Node's own registry (putRegistered), by rust/goldens/node-writers.mjs.
    const NODE_FILE: &str = include_str!("../tests/goldens/profiles.json");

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
}
