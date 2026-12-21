use super::*;
use crate::sync::collate::hash_of;
use crate::sync::testkit::{golden_json, machine, machine_from, node_journal_values};

#[test]
fn this_machines_state_is_what_node_pushed_key_for_key_and_value_for_value() {
    let m = machine_from("n1");
    let local = Local::new(&m.home, &m.env);
    let snapshot = local.snapshot();
    let state = golden_json("n1/sync/state.json");
    let keys: Vec<&str> = snapshot.iter().map(|(k, _)| k.as_str()).collect();
    assert_eq!(
        keys,
        [
            "profile/glm",
            "secret/glm",
            "profile/ml",
            "profile/work",
            "router",
            "active",
            "pin/~/proj"
        ]
    );
    // (A round applies and pushes profiles before secrets; this is the order Node lists them in.)
    // A profile hashes as this zclaude writes it (the registry's version 2), the rest as Node did.
    for (key, value) in &snapshot {
        let mine = state["applied"][key]["hash"]
            .as_str()
            .unwrap_or_else(|| panic!("{key}"));
        if key.starts_with("profile/") {
            assert_ne!(
                hash_of(value),
                mine,
                "{key}: version 2 against Node's version 1"
            );
        } else {
            assert_eq!(hash_of(value), mine, "{key} hashes as Node hashed it");
        }
    }
    // And the values are what Node wrote into the journal, a profile read through the
    // registry's converter.
    for (key, value) in node_journal_values() {
        let mine = snapshot.iter().find(|(k, _)| *k == key).map(|(_, v)| v);
        let expected = crate::model::registry::v1::convert_synced(&value).unwrap_or(value);
        assert_eq!(mine, Some(&expected), "{key}");
    }
}

#[test]
fn a_profile_travels_without_its_directory_or_its_dates() {
    let m = machine_from("n1");
    let snapshot = Local::new(&m.home, &m.env).snapshot();
    let work = &snapshot
        .iter()
        .find(|(k, _)| k == "profile/work")
        .unwrap()
        .1;
    assert_eq!(
        work.as_object().unwrap().keys().collect::<Vec<_>>(),
        ["provider", "label", "login"]
    );
    assert_eq!(
        work["login"]
            .as_object()
            .unwrap()
            .keys()
            .collect::<Vec<_>>(),
        ["share", "account"],
        "never the directory"
    );
    let ml = &snapshot.iter().find(|(k, _)| k == "profile/ml").unwrap().1;
    assert_eq!(ml["server"]["model"]["id"], "qwen-local");
    assert!(ml.get("login").is_none(), "a server has no account");
    assert!(
        snapshot
            .iter()
            .all(|(_, v)| !v.to_string().contains("/profiles/")),
        "no machine paths"
    );
}

#[test]
fn a_zai_key_travels_with_its_email_and_other_providers_send_none() {
    let m = machine_from("n1");
    let snapshot = Local::new(&m.home, &m.env).snapshot();
    let secret = &snapshot.iter().find(|(k, _)| k == "secret/glm").unwrap().1;
    assert_eq!(
        secret,
        &serde_json::json!({ "kind": "zai", "apiKey": "zai-test-key-not-real", "email": "zai@example.com" })
    );
    assert_eq!(
        snapshot
            .iter()
            .filter(|(k, _)| k.starts_with("secret/"))
            .count(),
        1
    );
}

#[test]
fn a_machine_that_never_touched_routing_or_accounts_says_nothing_of_them() {
    let m = machine();
    assert!(Local::new(&m.home, &m.env).snapshot().is_empty());
    std::fs::write(m.home.route_table(), "{ not json").unwrap();
    assert!(
        Local::new(&m.home, &m.env).snapshot().is_empty(),
        "an unreadable table is not synced"
    );
}

#[cfg(unix)]
#[test]
fn the_default_account_is_not_synced_and_a_pin_is_written_from_the_home_directory() {
    let m = machine();
    let local = Local::new(&m.home, &m.env);
    assert_eq!(
        local.portable_folder(&format!("{}/work/proj", m.user.display())),
        "~/work/proj"
    );
    assert_eq!(local.portable_folder("/srv/elsewhere"), "/srv/elsewhere");
    assert_eq!(
        local.portable_folder(&m.user.display().to_string()),
        m.user.display().to_string()
    );
    assert_eq!(local.local_folder("~/work/proj"), m.user.join("work/proj"));
    assert_eq!(
        local.local_folder("/srv/elsewhere"),
        Path::new("/srv/elsewhere")
    );
    std::fs::write(
        m.home.root().join("accounts.json"),
        r#"{"active":"claude","pins":{}}"#,
    )
    .unwrap();
    assert!(local.snapshot().is_empty());
    std::fs::write(
        m.home.root().join("accounts.json"),
        r#"{"active":"  work ","pins":{"": "x", "/srv/a": "", "/srv/b": "glm"}}"#,
    )
    .unwrap();
    let keys = local.snapshot();
    assert_eq!(keys.len(), 2);
    assert_eq!(keys[0], ("active".to_owned(), serde_json::json!("work")));
    assert_eq!(keys[1], ("pin//srv/b".to_owned(), serde_json::json!("glm")));
}

#[test]
fn a_malformed_registry_entry_is_left_out_not_fatal() {
    let m = machine();
    std::fs::write(
        m.home.registry(),
        r#"{"version":1,"profiles":{"bad":{"provider":"anthropic"},"ok":{"provider":"anthropic","dir":"/x/ok/home"}}}"#,
    )
    .unwrap();
    let keys: Vec<_> = Local::new(&m.home, &m.env)
        .snapshot()
        .into_iter()
        .map(|(k, _)| k)
        .collect();
    assert_eq!(keys, ["profile/ok"]);
}

#[test]
fn a_lock_travels_with_its_profile_and_an_unlocked_one_sends_none() {
    let m = machine_from("n1");
    let path = m.home.registry();
    let (mut registry, _) =
        crate::model::registry::Registry::read(&path, std::path::Path::new("/"));
    registry.set_lock(
        "work",
        Some(crate::model::registry::Lock {
            until: Some("2026-12-21T18:00:00.000Z".into()),
            why: Some("desktop".into()),
        }),
    );
    registry.write(&path).unwrap();
    let snapshot = Local::new(&m.home, &m.env).snapshot();
    let of = |name: &str| snapshot.iter().find(|(k, _)| k == name).unwrap().1.clone();
    assert_eq!(
        of("profile/work")["lock"],
        serde_json::json!({ "until": "2026-12-21T18:00:00.000Z", "why": "desktop" })
    );
    assert!(of("profile/glm").get("lock").is_none());
}
