//! The one-time converter of a version 1 `profiles.json` to version 2.
//!
//! Version 1 is what Node's registry.js wrote and Rust 0.7.0 kept: no `version` that
//! mattered, every login flat (`provider`, `dir`, `share`, `account`), and a server of the
//! owner's own spelled `provider: "vllm"` with `url`, `network`, `model` and `equivalent` at
//! the top. This is the only code that knows the `vllm` spelling. It is deleted in the
//! release after both machines (mbp, mini) run version 2, with the `profiles.json` golden
//! under `goldens/model` and the tests that read it.

use serde_json::{Map, Value, json};

use super::NETWORKS;
use crate::model::paths::canonical_config_dir;
use crate::model::tiers::Tier;
use std::path::Path;

/// The version 1 file as a version 2 one: `{"version": 2, "profiles": {...}}`, every
/// record converted, in the file's order; and the names of the entries dropped as Node's
/// `sanitize` dropped them.
pub(crate) fn convert(value: &Value, cwd: &Path) -> (Value, Vec<String>) {
    let mut profiles = Map::new();
    let mut dropped = Vec::new();
    for (name, entry) in value
        .get("profiles")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
    {
        match record(name, entry, cwd) {
            Some(record) => {
                profiles.insert(name.clone(), record);
            }
            None => dropped.push(name.clone()),
        }
    }
    (
        json!({ "version": super::REGISTRY_VERSION, "profiles": profiles }),
        dropped,
    )
}

/// One version 1 entry as a version 2 record.
fn record(name: &str, entry: &Value, cwd: &Path) -> Option<Value> {
    let entry = entry.as_object()?;
    let text = |field: &str| entry.get(field).and_then(Value::as_str).map(str::to_owned);
    let mut out = Map::new();
    out.insert("name".into(), name.into());
    let provider = entry.get("provider").and_then(Value::as_str);
    if provider == Some("vllm") {
        out.insert("provider".into(), "local".into());
        out.insert("server".into(), server(entry)?);
    } else {
        out.insert(
            "provider".into(),
            if provider == Some("zai") {
                "zai"
            } else {
                "anthropic"
            }
            .into(),
        );
        let dir = text("dir").filter(|d| !d.trim().is_empty())?;
        let dir = canonical_config_dir(&dir, cwd).ok()?;
        let share = entry.get("share").filter(|s| s.is_object());
        let on = |field: &str| share.and_then(|s| s.get(field)) != Some(&Value::Bool(false));
        out.insert(
            "login".into(),
            json!({
                "dir": dir,
                "share": { "config": on("config"), "history": on("history") },
                "account": entry.get("account").and_then(super::Binding::from_value)
                    .map_or(Value::Null, |b| json!({
                        "accountUuid": b.account_uuid, "organizationUuid": b.organization_uuid,
                        "email": b.email, "organization": b.organization, "boundAt": b.bound_at })),
            }),
        );
    }
    for field in ["label", "createdAt"] {
        if let Some(value) = text(field) {
            out.insert(field.into(), value.into());
        }
    }
    let roles = crate::model::roles::from_value(entry.get("roles"));
    if !roles.is_empty() {
        out.insert("roles".into(), crate::model::roles::to_value(&roles));
    }
    if let Some(lock) = entry.get("lock").and_then(super::Lock::from_value) {
        out.insert("lock".into(), lock.to_value());
    }
    Some(Value::Object(out))
}

/// Node's `sanitizeLocal` (registry.js:59-83): a URL, the model, and the fields with a fallback.
fn server(entry: &Map<String, Value>) -> Option<Value> {
    let model = entry.get("model")?;
    let id = model
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())?;
    let window = model
        .get("contextWindow")
        .and_then(crate::model::js::number)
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
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // a safe positive integer
    Some(json!({
        "url": url,
        "network": pick("network", &NETWORKS, "internet"),
        "model": {
            "id": id,
            "contextWindow": window.map(|n| n as u64),
            "tools": model.get("tools") == Some(&Value::Bool(true)),
        },
        "standIn": entry
            .get("equivalent")
            .and_then(Value::as_str)
            .and_then(Tier::of_claude_family)
            .unwrap_or(Tier::T3)
            .as_str(),
    }))
}

fn is_safe_positive_integer(n: f64) -> bool {
    const MAX_SAFE: f64 = 9_007_199_254_740_991.0;
    n.fract() == 0.0 && n > 0.0 && n <= MAX_SAFE
}

/// Whether a synced profile value (`profile/<name>`) is in the version 1 shape: the login's
/// or the server's facts at the top, nothing typed under `login` or `server`.
#[must_use]
pub(crate) fn is_v1_record(value: &Value) -> bool {
    let Some(object) = value.as_object() else {
        return false;
    };
    let old = ["dir", "share", "account", "url", "model", "equivalent"];
    object.keys().any(|k| old.contains(&k.as_str()))
        && !object.contains_key("login")
        && !object.contains_key("server")
}

/// A version 1 synced profile value in the version 2 portable shape (`sync::local::portable`),
/// for a vault an earlier zclaude wrote to. A login's `dir` never travelled, so none is
/// required here; a server's entry is read as Node's `sanitizeLocal` read it. `None` for a
/// value that is not version 1 or could not be read.
#[must_use]
pub(crate) fn convert_synced(value: &Value) -> Option<Value> {
    if !is_v1_record(value) {
        return None;
    }
    let entry = value.as_object()?;
    let mut out = Map::new();
    out.insert(
        "provider".into(),
        match entry.get("provider").and_then(Value::as_str) {
            Some("vllm") => "local".into(),
            Some("zai") => "zai".into(),
            _ => "anthropic".into(),
        },
    );
    if entry.get("provider").and_then(Value::as_str) == Some("vllm") {
        out.insert("server".into(), server(entry)?);
    } else {
        let share = entry.get("share").filter(|s| s.is_object());
        let on = |field: &str| share.and_then(|s| s.get(field)) != Some(&Value::Bool(false));
        out.insert(
            "login".into(),
            json!({
                "share": { "config": on("config"), "history": on("history") },
                "account": entry.get("account").and_then(super::Binding::from_value)
                    .map_or(Value::Null, |b| json!({
                        "accountUuid": b.account_uuid, "organizationUuid": b.organization_uuid,
                        "email": b.email, "organization": b.organization, "boundAt": b.bound_at })),
            }),
        );
    }
    for field in ["label", "lock"] {
        if let Some(value) = entry.get(field) {
            out.insert(field.into(), value.clone());
        }
    }
    Some(Value::Object(out))
}
