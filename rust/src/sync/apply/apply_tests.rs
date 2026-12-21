use std::path::Path;

use serde_json::json;

use super::*;
use crate::sync::testkit::{
    fake_daemon, golden_json, golden_text, machine, machine_from, node_value,
};

fn local_with_daemon(
    m: &crate::sync::testkit::Machine,
) -> (Local<'_>, crate::sync::testkit::Calls) {
    let (client, calls) = fake_daemon();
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

#[test]
fn a_new_claude_profile_is_added_through_the_daemon_then_given_its_label_and_account() {
    let m = machine();
    let (mut local, calls) = local_with_daemon(&m);
    assert_eq!(
        local
            .apply("profile/work", &node_value("profile/work"))
            .unwrap(),
        "work added"
    );
    let calls = calls.lock().unwrap();
    assert_eq!(calls.len(), 2);
    assert_eq!(
        (calls[0].0.as_str(), calls[0].1.as_str()),
        ("POST", "profiles")
    );
    assert_eq!(
        calls[0].2,
        json!({ "name": "work", "provider": "anthropic", "share": { "config": true, "history": false } })
    );
    assert_eq!(
        (calls[1].0.as_str(), calls[1].1.as_str()),
        ("PATCH", "profiles/work")
    );
    assert_eq!(calls[1].2["label"], "Work");
    assert_eq!(calls[1].2["account"]["accountUuid"], "a-1");
}

#[test]
fn a_local_server_profile_is_added_whole() {
    let m = machine();
    let (mut local, calls) = local_with_daemon(&m);
    local
        .apply("profile/ml", &node_value("profile/ml"))
        .unwrap();
    let calls = calls.lock().unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].2["provider"], "local");
    assert_eq!(calls[0].2["model"]["id"], "qwen-local");
    assert_eq!(calls[0].2["name"], "ml");
}

#[test]
fn an_existing_profile_is_patched_without_its_provider_and_a_removed_one_is_deleted() {
    let m = machine_from("n1");
    let (mut local, calls) = local_with_daemon(&m);
    assert_eq!(
        local
            .apply("profile/work", &node_value("profile/work"))
            .unwrap(),
        "work updated"
    );
    assert_eq!(
        local.apply("profile/work", &Value::Null).unwrap(),
        "work removed"
    );
    assert_eq!(
        local.apply("profile/ghost", &Value::Null).unwrap(),
        "ghost already gone"
    );
    let calls = calls.lock().unwrap();
    assert_eq!(calls.len(), 2, "a profile already gone costs no call");
    assert_eq!(
        (calls[0].0.as_str(), calls[0].1.as_str()),
        ("PATCH", "profiles/work")
    );
    assert!(calls[0].2.get("provider").is_none());
    assert_eq!(
        (calls[1].0.as_str(), calls[1].1.as_str()),
        ("DELETE", "profiles/work")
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
fn a_key_this_zclaude_does_not_know_is_reported_not_applied() {
    let m = machine();
    let (mut local, _) = local_with_daemon(&m);
    assert!(
        local
            .apply("future/thing", &json!(1))
            .unwrap()
            .contains("update zclaude")
    );
}

#[test]
fn a_profile_moved_aside_takes_the_machines_name() {
    let m = machine_from("n1");
    let (mut local, calls) = local_with_daemon(&m);
    assert_eq!(
        local.move_aside("work", "MacBook-Pro.local").unwrap(),
        "work-macbook-pro"
    );
    assert_eq!(
        calls.lock().unwrap()[0].2,
        json!({ "name": "work-macbook-pro" })
    );
    assert_eq!(host_tag("Vipin's Mac Mini.local"), "vipin-s-mac-mini");
    assert_eq!(host_tag("..."), "here");
    assert_eq!(host_tag(""), "here");
}
