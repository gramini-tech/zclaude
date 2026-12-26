use std::path::Path;

use serde_json::json;

use super::*;
use crate::model::registry::Registry;
use crate::sync::local::portable;
use crate::sync::testkit::{
    daemon_of, fake_daemon, golden_json, golden_text, machine, machine_from, node_value,
};

fn local_with_daemon(
    m: &crate::sync::testkit::Machine,
) -> (Local<'_>, crate::sync::testkit::Calls) {
    local_of(m, fake_daemon())
}

fn local_of(
    m: &crate::sync::testkit::Machine,
    (client, calls): (crate::model::api::Client, crate::sync::testkit::Calls),
) -> (Local<'_>, crate::sync::testkit::Calls) {
    let mut local = Local::new(&m.home, &m.env);
    local.daemon = Some(client);
    (local, calls)
}

fn json_at(path: &Path) -> Value {
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

#[test]
fn the_route_table_is_written_as_node_writes_it() {
    let m = machine();
    let (mut local, _) = local_with_daemon(&m);
    assert_eq!(
        local.apply("router", &node_value("router")).unwrap(),
        "router table updated"
    );
    assert_eq!(
        std::fs::read_to_string(m.home.route_table()).unwrap(),
        golden_text("n2/router.json")
    );
}

#[test]
fn a_table_without_its_readme_gets_the_default_one_first() {
    let m = machine();
    let (mut local, _) = local_with_daemon(&m);
    local.apply("router", &json!({ "version": 2 })).unwrap();
    let written = json_at(&m.home.route_table());
    assert_eq!(
        written.as_object().unwrap().keys().collect::<Vec<_>>(),
        ["_readme", "version"]
    );
    assert_eq!(
        local.apply("router", &Value::Null).unwrap(),
        "router table left alone"
    );
}

#[test]
fn the_active_account_and_a_pin_land_in_accounts_json_and_clear_the_launch_table() {
    let m = machine_from("n2");
    std::fs::remove_file(m.home.root().join("accounts.json")).unwrap();
    std::fs::write(m.home.root().join("launch.env"), "x").unwrap();
    let (mut local, _) = local_with_daemon(&m);
    assert_eq!(
        local.apply("active", &json!("work")).unwrap(),
        "new sessions start on work"
    );
    assert_eq!(
        local.apply("pin/~/proj", &json!("glm")).unwrap(),
        "~/proj pinned to glm"
    );
    let ours = json_at(&m.home.root().join("accounts.json"));
    let node = golden_json("n2/accounts.json");
    assert_eq!(ours["active"], node["active"]);
    assert_eq!(
        ours.as_object().unwrap().keys().collect::<Vec<_>>(),
        node.as_object().unwrap().keys().collect::<Vec<_>>()
    );
    let (dir, account) = ours["pins"].as_object().unwrap().iter().next().unwrap();
    assert!(dir.ends_with("/user/proj") && account == "glm", "{ours}");
    assert!(
        !m.home.root().join("launch.env").exists(),
        "the shim's table is rebuilt"
    );
    assert_eq!(
        local.apply("active", &Value::Null).unwrap(),
        "new sessions start on claude"
    );
    assert_eq!(
        local.apply("pin/~/proj", &Value::Null).unwrap(),
        "~/proj unpinned"
    );
    assert!(
        json_at(&m.home.root().join("accounts.json"))["pins"]
            .as_object()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn a_pin_for_a_folder_this_machine_lacks_waits_for_it() {
    let m = machine();
    let (mut local, _) = local_with_daemon(&m);
    let said = local.apply("pin/~/nowhere", &json!("glm")).unwrap();
    assert_eq!(
        said,
        "~/nowhere is not on this machine; its pin waits for it"
    );
    assert!(!m.home.root().join("accounts.json").exists());
}

/// `m`'s own profile `name`, as it would sync.
fn synced(m: &crate::sync::testkit::Machine, name: &str) -> Value {
    portable(
        Registry::read(&m.home.registry(), std::path::Path::new("/"))
            .0
            .get(name)
            .unwrap(),
    )
}

#[test]
fn a_profile_of_the_vault_is_here_what_it_is_there() {
    let m = machine();
    let (mut local, _) = local_of(&m, daemon_of(&m));
    let whole = json!({
        "provider": "anthropic", "label": "Work",
        "limits": { "plan": "credits", "monthlyUsd": 100 },
        "lock": { "until": null, "why": "desk work" },
        "login": {
            "share": { "config": true, "history": false },
            "account": {
                "accountUuid": "a-1", "organizationUuid": "o-1", "email": "a@b.c",
                "organization": null, "boundAt": null,
            },
        },
    });
    // With no more than a provider and what it shares, which is how most of them are.
    let bare = json!({
        "provider": "anthropic",
        "login": { "share": { "config": true, "history": true }, "account": null },
    });
    assert_eq!(local.apply("profile/bare", &bare).unwrap(), "bare added");
    assert_eq!(synced(&m, "bare"), bare);
    assert_eq!(local.apply("profile/work", &whole).unwrap(), "work added");
    assert_eq!(synced(&m, "work"), whole);

    // What was taken away there goes here too, and what it shares changes.
    let mut less = whole.clone();
    for field in ["label", "limits", "lock"] {
        less.as_object_mut().unwrap().shift_remove(field);
    }
    less["login"]["share"] = json!({ "config": false, "history": false });
    assert_eq!(local.apply("profile/work", &less).unwrap(), "work updated");
    assert_eq!(synced(&m, "work"), less);

    // Nobody is signed in there: here somebody is, and that stands.
    let mut nobody = less.clone();
    nobody["login"]["account"] = Value::Null;
    local.apply("profile/work", &nobody).unwrap();
    assert_eq!(synced(&m, "work"), less);

    let server = node_value("profile/ml");
    let server = crate::model::registry::v1::convert_synced(&server).unwrap_or(server);
    assert_eq!(local.apply("profile/ml", &server).unwrap(), "ml added");
    assert_eq!(synced(&m, "ml"), server);
    assert_eq!(local.apply("profile/ml", &server).unwrap(), "ml updated");
    assert_eq!(synced(&m, "ml"), server);

    assert_eq!(
        local.apply("profile/work", &Value::Null).unwrap(),
        "work removed"
    );
    assert_eq!(
        local.apply("profile/work", &Value::Null).unwrap(),
        "work already gone"
    );
}

#[test]
fn with_no_daemon_a_profile_change_says_so_instead_of_doing_half() {
    let m = machine();
    let mut local = Local::new(&m.home, &m.env);
    let error = local
        .apply("profile/work", &node_value("profile/work"))
        .unwrap_err();
    assert!(error.to_string().contains("through the daemon"), "{error}");
}

#[test]
fn a_zai_key_is_stored_in_the_profiles_credentials_file_with_nodes_fields() {
    let m = machine_from("n1");
    let creds = m.home.root().join("profiles/glm/zai-credentials.json");
    let node_shape: Vec<String> = golden_json("n1/profiles/glm/zai-credentials.json")
        .as_object()
        .unwrap()
        .keys()
        .cloned()
        .collect();
    std::fs::remove_file(&creds).unwrap();
    let (mut local, _) = local_with_daemon(&m);
    let value = json!({ "kind": "zai", "apiKey": "synced-key-not-real", "email": "z@example.com" });
    assert_eq!(
        local.apply("secret/glm", &value).unwrap(),
        "glm's zai key stored"
    );
    let stored = json_at(&creds);
    assert_eq!(
        stored
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect::<Vec<_>>(),
        node_shape
    );
    assert_eq!(
        (stored["apiKey"].as_str(), stored["email"].as_str()),
        (Some("synced-key-not-real"), Some("z@example.com"))
    );
    let meta = json_at(&m.home.root().join("profiles/glm/zai-profile.json"));
    assert_eq!(
        (meta["source"].as_str(), meta["location"].as_str()),
        (Some("sync"), Some("file"))
    );
    #[cfg(unix)]
    assert_eq!(
        std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(&creds).unwrap().permissions())
            & 0o777,
        0o600
    );
    assert_eq!(
        local.apply("secret/glm", &Value::Null).unwrap(),
        "glm's synced credential removed"
    );
    assert!(!creds.exists());
}

#[test]
fn a_key_for_a_profile_not_here_yet_waits_and_an_unknown_kind_is_not_stored() {
    let m = machine_from("n1");
    let (mut local, _) = local_with_daemon(&m);
    let said = local
        .apply("secret/later", &json!({ "kind": "zai", "apiKey": "k" }))
        .unwrap();
    assert!(said.contains("waits for it"), "{said}");
    let said = local
        .apply("secret/glm", &json!({ "kind": "oauth", "apiKey": "k" }))
        .unwrap();
    assert!(said.contains("does not know"), "{said}");
    assert!(
        local
            .apply("secret/glm", &json!({ "kind": "zai", "apiKey": "" }))
            .is_err()
    );
}

#[test]
fn a_key_this_cdeck_does_not_know_is_reported_not_applied() {
    let m = machine();
    let (mut local, _) = local_with_daemon(&m);
    assert!(
        local
            .apply("future/thing", &json!(1))
            .unwrap()
            .contains("update cdeck")
    );
}

#[test]
fn a_profile_moved_aside_takes_the_machines_name() {
    let m = machine_from("n1");
    let (mut local, _) = local_of(&m, daemon_of(&m));
    let before = synced(&m, "work");
    assert_eq!(
        local.move_aside("work", "MacBook-Pro.local").unwrap(),
        "work-macbook-pro"
    );
    assert_eq!(synced(&m, "work-macbook-pro"), before);
    assert!(
        Registry::read(&m.home.registry(), std::path::Path::new("/"))
            .0
            .get("work")
            .is_none()
    );
    assert_eq!(host_tag("Robin's Mac Mini.local"), "robin-s-mac-mini");
    assert_eq!(host_tag("..."), "here");
    assert_eq!(host_tag(""), "here");
}
