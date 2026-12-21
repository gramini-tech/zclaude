//! Shared fixtures of the tests: the goldens Node's own sync code wrote
//! (rust/goldens/sync, from rust/goldens/sync-writers.mjs), scratch machines built from
//! them, a vault folder holding them, and a stand-in for the daemon's API.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use crate::model::api::Client;
use crate::model::env::Env;
use crate::model::paths::Home;
use serde_json::Value;

use crate::sync::crypto::{Key, decode_key};
use crate::sync::drive::memory::MemoryDrive;

pub fn goldens() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("goldens/sync")
}

pub fn golden_text(relative: &str) -> String {
    std::fs::read_to_string(goldens().join(relative))
        .unwrap_or_else(|e| panic!("golden {relative}: {e}"))
}

pub fn golden_json(relative: &str) -> Value {
    serde_json::from_str(&golden_text(relative)).unwrap()
}

pub fn meta() -> Value {
    golden_json("meta.json")
}

pub fn vault_key() -> Key {
    decode_key(meta()["vaultKey"].as_str().unwrap()).unwrap()
}

/// The vault folder as Node's two rounds and the join left it.
pub fn golden_drive() -> MemoryDrive {
    let drive = MemoryDrive::new();
    let mut names: Vec<_> = std::fs::read_dir(goldens().join("drive"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    // The keyring first: it is the oldest file, as in Drive.
    names.sort_by_key(|n| (n != "keyring.json", n.clone()));
    for name in names {
        drive.plant(
            &name,
            &std::fs::read_to_string(goldens().join("drive").join(&name)).unwrap(),
        );
    }
    drive
}

/// A scratch machine: its own zclaude home and user home, nothing shared with the real ones.
pub struct Machine {
    /// Keeps the scratch directory alive as long as the machine.
    pub _root: tempfile::TempDir,
    pub home: Home,
    pub env: Env,
    pub user: PathBuf,
}

pub fn machine() -> Machine {
    let root = tempfile::tempdir().unwrap();
    let canonical = std::fs::canonicalize(root.path()).unwrap();
    // Windows canonicalises to a verbatim `\\?\C:\...` path, which no zclaude path ever is.
    let base = PathBuf::from(
        canonical
            .to_string_lossy()
            .strip_prefix(r"\\?\")
            .unwrap_or(&canonical.to_string_lossy())
            .to_owned(),
    );
    let user = base.join("user");
    let zhome = user.join(".zclaude");
    std::fs::create_dir_all(&zhome).unwrap();
    let env = Env::from_pairs([
        ("HOME", user.to_str().unwrap()),
        ("ZCLAUDE_HOME", zhome.to_str().unwrap()),
        ("ZCLAUDE_NO_KEYCHAIN", "1"),
        ("USER", "tester"),
    ]);
    Machine {
        _root: root,
        home: Home::at(zhome),
        env,
        user,
    }
}

/// A scratch machine holding Node machine `which` ("n1" or "n2") as the goldens left it, its
/// scratch paths rewritten to this one's.
pub fn machine_from(which: &str) -> Machine {
    let m = machine();
    let old = meta()[which]["userHome"].as_str().unwrap().to_owned();
    copy_tree(
        &goldens().join(which),
        m.home.root(),
        &old,
        m.user.to_str().unwrap(),
    );
    std::fs::create_dir_all(m.user.join("proj")).unwrap();
    m
}

fn copy_tree(from: &Path, to: &Path, old: &str, new: &str) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &target, old, new);
        } else {
            // A Windows path put into JSON text has its backslashes escaped.
            let is_json = entry.path().extension().is_some_and(|e| e == "json");
            let new = if cfg!(windows) && is_json {
                new.replace('\\', "\\\\")
            } else {
                new.to_owned()
            };
            let text = std::fs::read_to_string(entry.path())
                .unwrap()
                .replace(old, &new);
            std::fs::write(target, text).unwrap();
        }
    }
}

/// What a stand-in daemon was asked: method, path after `/__zclaude/api/`, body.
pub type Calls = Arc<Mutex<Vec<(String, String, Value)>>>;

/// A daemon that answers every call with `{}` and records it.
pub fn fake_daemon() -> (Client, Calls) {
    fake_daemon_doing(|_, _, _| {})
}

/// The accounts area's part of a profile change, enough for a round to continue: a stand-in daemon
/// that adds, patches, renames and removes entries of `profiles.json` (version 2) under `home`.
pub fn fake_daemon_with_profiles(home: &Path) -> (Client, Calls) {
    let home = home.to_owned();
    fake_daemon_doing(move |method, path, body| {
        let file = home.join("profiles.json");
        let mut registry: Value = std::fs::read_to_string(&file)
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_else(|| serde_json::json!({ "version": 2, "profiles": {} }));
        let name = path.strip_prefix("profiles/").map(str::to_owned);
        let profiles = registry["profiles"].as_object_mut().unwrap();
        match (method, name) {
            ("POST", None) => {
                let name = body["name"].as_str().unwrap().to_owned();
                let mut entry = body.clone();
                if body["provider"] != "local" {
                    let dir = home.join("profiles").join(&name).join("home");
                    entry["login"] = serde_json::json!({
                        "dir": dir.display().to_string(),
                        "share": {
                            "config": body["share"]["config"] != false,
                            "history": body["share"]["history"] != false,
                        },
                        "account": null,
                    });
                    entry["createdAt"] = serde_json::json!("2026-12-20T09:00:00.000Z");
                }
                profiles.insert(name, entry);
            }
            ("PATCH", Some(name)) => {
                if let Some(new) = body["name"].as_str() {
                    if let Some(entry) = profiles.remove(&name) {
                        profiles.insert(new.to_owned(), entry);
                    }
                } else if let Some(entry) = profiles.get_mut(&name) {
                    for (k, v) in body.as_object().unwrap() {
                        // `share` and `account` are the login's, as the daemon's patch reads them.
                        if matches!(k.as_str(), "share" | "account") {
                            let login = entry
                                .as_object_mut()
                                .unwrap()
                                .entry("login".to_owned())
                                .or_insert_with(|| serde_json::json!({}));
                            login[k] = v.clone();
                        } else {
                            entry[k] = v.clone();
                        }
                    }
                }
            }
            ("DELETE", Some(name)) => {
                profiles.remove(&name);
            }
            _ => {}
        }
        std::fs::write(file, serde_json::to_string_pretty(&registry).unwrap()).unwrap();
    })
}

/// A stand-in daemon that also runs `hook` on each call (method, path, body).
pub fn fake_daemon_doing(hook: impl Fn(&str, &str, &Value) + Send + 'static) -> (Client, Calls) {
    let calls: Calls = Arc::default();
    let seen = Arc::clone(&calls);
    let (base, _) = crate::model::testkit::http_server(move |request| {
        let path = request
            .target
            .trim_start_matches("/__zclaude/api/")
            .to_owned();
        let body: Value = serde_json::from_str(&request.body).unwrap_or(Value::Null);
        hook(&request.method, &path, &body);
        seen.lock()
            .unwrap()
            .push((request.method.clone(), path, body));
        crate::model::testkit::Answer::status(200, "{}")
    });
    let address = base.trim_start_matches("http://").parse().unwrap();
    (Client::at(address, "test-token"), calls)
}

/// The vault's entries as Node's journal holds them: key to value.
pub fn node_journal_values() -> Vec<(String, Value)> {
    let m = meta();
    let machine = m["n1"]["machine"].as_str().unwrap().to_owned();
    let text = golden_text(&format!("drive/journal-{machine}.json"));
    let journal = crate::sync::journal::open_journal(&text, &vault_key()).unwrap();
    journal
        .entries
        .into_iter()
        .map(|(k, e)| (k, e.value))
        .collect()
}

pub fn node_value(key: &str) -> Value {
    node_journal_values()
        .into_iter()
        .find(|(k, _)| k == key)
        .unwrap()
        .1
}
