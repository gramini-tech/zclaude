//! A lock as the registry holds it: written and read, kept across a re-register, a rename
//! and a patch, and what it means in time.

use super::*;

const NODE_FILE: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/goldens/model/profiles.json"
));

fn read(path: &Path) -> Registry {
    Registry::read(path, Path::new("/")).0
}

/// The golden as version 2 bytes, as a read of the version 1 file writes it back.
fn v2_bytes() -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("profiles.json");
    std::fs::write(&path, NODE_FILE).unwrap();
    let _ = read(&path);
    (dir, path)
}

#[test]
fn a_lock_round_trips_through_a_registry_node_wrote_and_unlocking_restores_its_bytes() {
    let (_dir, path) = v2_bytes();
    let node_bytes = std::fs::read_to_string(&path).unwrap();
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
    let written: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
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
    assert_eq!(std::fs::read_to_string(&path).unwrap(), node_bytes);
    assert!(registry.set_lock("nope", None).is_none());
}

#[test]
fn a_lock_survives_a_re_register_a_rename_and_a_patch() {
    let (_dir, path) = v2_bytes();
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
    registry
        .patch("chinese", &json!({ "label": "GLM 2" }))
        .unwrap();
    assert!(registry.get("chinese").unwrap().lock.is_some());
    let renamed = registry.rename("chinese", "glm").unwrap();
    assert_eq!(renamed.lock, Some(Lock::default()));
    registry.patch("glm", &json!({ "lock": null })).unwrap();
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
        Profile::from_value(
            "w",
            &json!({ "name": "w", "provider": "anthropic", "login": { "dir": "/d" }, "lock": lock }),
        )
        .unwrap()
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
