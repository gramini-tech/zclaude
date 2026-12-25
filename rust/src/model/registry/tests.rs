use std::path::Path;

use serde_json::{Value, json};

use super::*;
use crate::model::tiers::Tier;
use crate::providers::ProviderId;

/// Written by Node's own registry (putRegistered), by rust/goldens/node-writers.mjs: version 1,
/// a binding on `gramini`, a server spelled `vllm`.
const NODE_FILE: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/goldens/model/profiles.json"
));

/// A version 1 file as Rust 0.7.0 left it: no `version`, roles and a lock appended after
/// Node's fields, a Z.ai login with a label, a server spelled `vllm`.
const LOCKED_V1_FILE: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/goldens/model/profiles-v1-locked.json"
));

fn cwd() -> &'static Path {
    Path::new("/")
}

/// Read a version 1 file: converted, written back as version 2, and what it says.
fn convert(text: &str) -> (tempfile::TempDir, Registry, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("profiles.json");
    std::fs::write(&path, text).unwrap();
    let (registry, warnings) = Registry::read(&path, cwd());
    assert!(
        warnings
            .iter()
            .any(|w| w.contains("converted to version 2")),
        "the conversion is said: {warnings:?}"
    );
    assert_eq!(warnings.len(), 1, "nothing else: {warnings:?}");
    let written: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(written["version"], 2, "written back at once");
    (dir, registry, path)
}

#[test]
fn a_node_registry_converts_on_first_read_and_stays_as_written() {
    let (_dir, registry, path) = convert(NODE_FILE);
    assert_eq!(registry.profiles.len(), 4);
    let again = Registry::read(&path, cwd());
    assert!(again.1.is_empty(), "a second read finds version 2");
    let first = std::fs::read_to_string(&path).unwrap();
    again.0.write(&path).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), first);
}

#[test]
fn a_v1_file_with_a_binding_roles_and_a_lock_converts() {
    let (_dir, registry, path) = convert(LOCKED_V1_FILE);
    let names: Vec<&str> = registry.profiles.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, ["work", "glm", "big"], "in the file's order");
    let work = registry.get("work").unwrap();
    assert_eq!(work.provider, ProviderId::Anthropic);
    let login = work.login.as_ref().unwrap();
    assert_eq!(login.dir, "/Users/u/.cdeck/profiles/work/home");
    assert!(login.share_config && !login.share_history);
    assert_eq!(
        work.account().map(Binding::account_key).as_deref(),
        Some("acct-9/org-9"),
        "both uuids, the key usage is filed under"
    );
    assert_eq!(work.label.as_deref(), Some("Work"));
    assert_eq!(
        work.created_at.as_deref(),
        Some("2026-12-01T09:00:00.000Z"),
        "createdAt moved after the label, kept"
    );
    assert_eq!(work.roles, [Role::Researcher, Role::Coding]);
    assert_eq!(
        work.lock,
        Some(Lock {
            until: Some("2026-12-29T18:00:00.000Z".into()),
            why: Some("desktop work".into())
        })
    );
    assert!(
        !work.may_run_session(),
        "roles and no master: no main session"
    );

    let glm = registry.get("glm").unwrap();
    assert_eq!(glm.provider, ProviderId::Zai);
    assert_eq!(glm.label.as_deref(), Some("GLM"));
    assert!(glm.login.is_some() && glm.server.is_none() && glm.account().is_none());

    let big = registry.get("big").unwrap();
    assert_eq!(big.provider, ProviderId::Local, "vllm is local");
    let server = big.server.as_ref().unwrap();
    assert_eq!(
        (
            server.url.as_str(),
            server.network.as_str(),
            server.stand_in.as_str()
        ),
        ("http://big.lan:8000/v1", "lan", "T3"),
        "the trailing slash is gone, the rest as written"
    );
    assert_eq!(
        server.model,
        LocalModel {
            id: "qwen3-32b".into(),
            context_window: Some(32768),
            tools: true
        }
    );
    assert!(big.login.is_none() && big.account().is_none());

    // The second write is the same version 2 bytes.
    let first = std::fs::read_to_string(&path).unwrap();
    let again = Registry::read(&path, cwd()).0;
    assert_eq!(
        again.to_value(),
        registry.to_value(),
        "version 2 reads back as the same records"
    );
    again.write(&path).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), first);
    let on_disk: Value = serde_json::from_str(&first).unwrap();
    assert_eq!(
        on_disk["profiles"]["big"],
        json!({
            "name": "big",
            "provider": "local",
            "server": {
                "url": "http://big.lan:8000/v1",
                "network": "lan",
                "model": { "id": "qwen3-32b", "contextWindow": 32768, "tools": true },
                "standIn": "T3"
            },
            "createdAt": "2026-12-03T09:00:00.000Z"
        }),
        "the record's shape: one, with the server's facts typed under it"
    );
    assert_eq!(
        on_disk["profiles"]["work"]["login"]["account"],
        json!({
            "accountUuid": "acct-9",
            "organizationUuid": "org-9",
            "email": "u@example.com",
            "organization": "Example Inc",
            "boundAt": "2026-12-01T00:00:00.000Z"
        })
    );
}

#[test]
fn a_v2_file_round_trips_byte_for_byte() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("profiles.json");
    let mut registry = Registry::default();
    for entry in [
        json!({ "name": "work", "provider": "anthropic", "dir": "/p/work/home", "share": { "history": false },
                "label": "Work", "account": { "accountUuid": "a", "organizationUuid": "o" },
                "roles": ["master"] }),
        json!({ "name": "glm", "provider": "zai", "dir": "/p/glm/home" }),
        json!({ "name": "ml", "provider": "local", "url": "http://ml.lan:8003/", "model": { "id": "q", "contextWindow": 1000, "tools": true },
                "network": "vpn", "standIn": "T4" }),
        json!({ "name": "2", "provider": "anthropic", "dir": "/p/two/home" }),
    ] {
        registry
            .put(&entry, "2026-12-21T00:00:00.000Z", cwd(), None)
            .unwrap();
    }
    registry.set_lock("glm", Some(Lock::default()));
    registry.write(&path).unwrap();
    let first = std::fs::read_to_string(&path).unwrap();
    let (again, warnings) = Registry::read(&path, cwd());
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(
        again.to_value(),
        registry.to_value(),
        "in the file's (JavaScript's) order"
    );
    again.write(&path).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), first);
}

#[test]
fn a_credential_header_is_refused_at_write() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("profiles.json");
    let mut registry = Registry::default();
    let entry = json!({
        "name": "work", "provider": "anthropic", "dir": "/p/work/home",
        "headers": { "authorization": "Bearer x", "x-tenant": "acme" }
    });
    let refused = registry
        .put(&entry, "2026-12-21T00:00:00.000Z", cwd(), None)
        .unwrap_err();
    assert!(
        matches!(refused, PutError::Invalid(ref why) if why.contains("authorization")),
        "{refused}"
    );
    registry.write(&path).unwrap();
    let (unchanged, warnings) = Registry::read(&path, cwd());
    assert!(
        unchanged.profiles.is_empty() && warnings.is_empty(),
        "nothing was registered: {warnings:?}"
    );
    for name in [
        "x-api-key",
        "X-Goog-Api-Key",
        "anthropic-beta",
        "ANTHROPIC_VERSION",
    ] {
        let entry =
            json!({ "name": "w", "provider": "anthropic", "dir": "/d", "headers": { name: "v" } });
        assert!(registry.put(&entry, "t", cwd(), None).is_err(), "{name}");
    }
    let fine = json!({ "name": "w", "provider": "anthropic", "dir": "/d", "headers": { "x-tenant": "acme" } });
    let made = registry.put(&fine, "t", cwd(), None).unwrap();
    assert_eq!(
        made.headers.get("x-tenant").map(String::as_str),
        Some("acme")
    );
    assert_eq!(made.to_value()["headers"], json!({ "x-tenant": "acme" }));
    let refused = registry
        .patch(
            "w",
            &json!({ "headers": { "x-tenant": "acme", "anthropic-beta": "x" } }),
        )
        .unwrap_err();
    assert!(refused.to_string().contains("anthropic-beta"), "{refused}");
    assert_eq!(
        registry.get("w").unwrap().headers.len(),
        1,
        "a refused patch changes nothing"
    );
}

#[test]
fn sanitises_a_v1_file_as_the_converter_does() {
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
    assert_eq!(
        warnings.len(),
        3,
        "the conversion, nodir and badurl: {warnings:?}"
    );
    assert!(warnings.iter().any(|w| w.contains("\"nodir\"")));
    assert!(warnings.iter().any(|w| w.contains("\"badurl\"")));
    let work = registry.get("work").unwrap();
    let login = work.login.as_ref().unwrap();
    assert_eq!(login.dir, "/a/c");
    assert!(
        login.share_config && login.share_history,
        "only a literal false turns sharing off"
    );
    assert_eq!(work.account(), None, "one uuid is no binding");
    assert_eq!(work.provider, ProviderId::Anthropic);
    let server = registry.get("srv").unwrap().server.as_ref().unwrap();
    assert_eq!(
        (
            server.url.as_str(),
            server.network.as_str(),
            server.stand_in.as_str()
        ),
        ("http://h:1", "internet", "T3")
    );
    assert_eq!(
        server.model,
        LocalModel {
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
fn a_malformed_v2_record_is_dropped_with_its_reason() {
    let raw = json!({
        "version": 2,
        "profiles": {
            "fine": { "name": "fine", "provider": "local",
                      "server": { "url": "http://h:1", "model": { "id": "m" } } },
            "nodir": { "name": "nodir", "provider": "zai", "login": { "share": {} } },
            "noword": { "name": "noword", "provider": "vulcan", "login": { "dir": "/d" } },
            "creds": { "name": "creds", "provider": "anthropic", "login": { "dir": "/d" }, "headers": { "x-api-key": "k" } }
        }
    });
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("profiles.json");
    store::write_json_atomic(&path, &raw, 0o600).unwrap();
    let (registry, warnings) = Registry::read(&path, cwd());
    assert_eq!(registry.names(), ["fine"]);
    assert_eq!(warnings.len(), 3, "{warnings:?}");
    assert!(
        warnings[0].contains("\"nodir\" needs a config directory"),
        "{warnings:?}"
    );
    assert!(warnings[1].contains("vulcan"), "{warnings:?}");
    assert!(warnings[2].contains("x-api-key"), "{warnings:?}");
    let before = std::fs::read_to_string(&path).unwrap();
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        before,
        "a version 2 file is not rewritten on read"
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
    let a =
        Binding::from_value(&json!({"accountUuid": "u", "organizationUuid": "o", "email": "x"}))
            .unwrap();
    let b =
        Binding::from_value(&json!({"accountUuid": "u", "organizationUuid": "o", "email": "y"}))
            .unwrap();
    let c =
        Binding::from_value(&json!({"accountUuid": "u", "organizationUuid": "o2", "email": "x"}))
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
fn roles_are_kept_written_after_the_facts_and_outlive_a_re_register() {
    let (_dir, mut registry, _path) = convert(NODE_FILE);
    assert!(
        registry
            .profiles
            .iter()
            .all(|p| p.roles.is_empty() && p.may_run_session()),
        "a Node file has no roles: every profile as before"
    );
    let patched = registry
        .patch("gramini", &json!({ "roles": ["coding", "researcher"] }))
        .unwrap()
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
        "last of all"
    );
    let mut copy = registry.clone();
    let cleared = registry
        .patch("gramini", &json!({ "roles": [] }))
        .unwrap()
        .unwrap();
    assert_eq!(cleared.roles, []);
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
fn put_patch_remove_and_rename() {
    let (_dir, mut registry, _path) = convert(NODE_FILE);
    let entry = json!({ "name": "new", "provider": "zai", "label": "GLM", "dir": "/n/new/home" });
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
    assert_eq!(again.label, None, "a re-register without a label has none");
    assert_eq!(
        registry
            .put(
                &json!({ "name": "srv", "provider": "local" }),
                "",
                cwd(),
                None
            )
            .unwrap_err(),
        PutError::Invalid("\"srv\" needs a server URL and a model.".into())
    );
    assert_eq!(
        registry
            .put(
                &json!({ "name": "srv", "provider": "vllm", "url": "http://h" }),
                "",
                cwd(),
                None
            )
            .unwrap_err(),
        PutError::Invalid(
            "\"srv\": \"vllm\" is not a provider. Use anthropic, zai, local, google, or one `cdeck account providers` lists."
                .into()
        ),
        "the old spelling is refused outside the converter"
    );
    let patched = registry
        .patch(
            "chinese",
            &json!({ "account": { "accountUuid": "a", "organizationUuid": "o", "boundAt": "t" } }),
        )
        .unwrap()
        .unwrap();
    assert_eq!(
        patched.account().map(Binding::account_key).as_deref(),
        Some("a/o")
    );
    assert!(registry.remove("chinese"));
    assert!(!registry.remove("chinese"));
    assert!(
        registry
            .patch("chinese", &json!({ "label": "x" }))
            .unwrap()
            .is_none()
    );
    let renamed = registry.rename("gramini", "gram").unwrap();
    assert_eq!(renamed.name, "gram");
    assert!(registry.rename("gramini", "x").is_none());
    assert_eq!(registry.names(), ["2", "gram", "ml", "new"]);
}

#[test]
fn a_server_record_is_put_from_what_a_client_sends() {
    let mut registry = Registry::default();
    let entry = json!({
        "name": "ml", "provider": "local", "url": "http://ml.lan:8003//", "network": "vpn",
        "model": { "id": " q ", "contextWindow": 1000, "tools": true }, "standIn": "t4",
        "label": "ML"
    });
    let made = registry.put(&entry, "t", cwd(), None).unwrap();
    let server = made.server.as_ref().unwrap();
    assert_eq!(
        (
            server.url.as_str(),
            server.network.as_str(),
            server.stand_in.as_str()
        ),
        ("http://ml.lan:8003", "vpn", "T4")
    );
    assert_eq!(server.model.id, "q");
    assert!(made.login.is_none() && made.provider == ProviderId::Local);
    assert!(registry.put(&json!({ "name": "x", "provider": "anthropic", "url": "http://h", "model": { "id": "m" } }), "t", cwd(), None).is_err(), "only a server without a credential takes a URL");
    assert_eq!(
        registry
            .put(&json!({ "name": "x", "provider": "zai" }), "t", cwd(), None)
            .unwrap_err(),
        PutError::NoDir
    );
}

#[test]
fn a_v1_servers_class_word_becomes_its_tier() {
    let raw = json!({
        "profiles": {
            "small": { "provider": "vllm", "url": "http://s:1", "model": { "id": "m" }, "equivalent": "haiku" },
            "mid": { "provider": "vllm", "url": "http://m:1", "model": { "id": "m" }, "equivalent": "sonnet" },
            "top": { "provider": "vllm", "url": "http://t:1", "model": { "id": "m" }, "equivalent": "opus" },
            "max": { "provider": "vllm", "url": "http://x:1", "model": { "id": "m" }, "equivalent": "fable" },
            "none": { "provider": "vllm", "url": "http://n:1", "model": { "id": "m" } }
        }
    });
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("profiles.json");
    store::write_json_atomic(&path, &raw, 0o600).unwrap();
    let (registry, _) = Registry::read(&path, cwd());
    let stand_in = |name: &str| {
        registry
            .get(name)
            .unwrap()
            .server
            .as_ref()
            .unwrap()
            .stand_in
    };
    assert_eq!(
        ["small", "mid", "top", "max", "none"].map(stand_in),
        [Tier::T4, Tier::T3, Tier::T2, Tier::T1, Tier::T3]
    );
    let written: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(written["profiles"]["small"]["server"]["standIn"], "T4");
    let (again, warnings) = Registry::read(&path, cwd());
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(
        again.get("max").unwrap().server.as_ref().unwrap().stand_in,
        Tier::T1
    );
}

#[test]
fn a_stand_in_that_is_not_a_tier_is_refused() {
    let mut registry = Registry::default();
    let entry = json!({ "name": "ml", "provider": "local", "url": "http://ml:1", "model": { "id": "q" },
                        "standIn": "haiku" });
    let made = registry.put(&entry, "t", cwd(), None).unwrap();
    assert_eq!(
        made.server.as_ref().unwrap().stand_in,
        Tier::T3,
        "a class word is no tier: the default, as an unreadable value always was"
    );
}
