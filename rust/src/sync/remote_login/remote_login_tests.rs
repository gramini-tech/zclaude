use std::path::Path;

use serde_json::json;

use super::*;
use crate::sync::crypto::{create_device_key, device_code};
use crate::sync::drive::memory::MemoryDrive;
use crate::sync::testkit::{golden_drive, golden_json, machine_from, meta};

const NOW: i64 = 1_797_757_200_000;

fn joiner() -> (String, DeviceKey) {
    let m = meta();
    let d = &m["joiner"]["device"];
    (
        m["joiner"]["machine"].as_str().unwrap().to_owned(),
        DeviceKey {
            public_key: d["publicKey"].as_str().unwrap().into(),
            private_key: d["privateKey"].as_str().unwrap().into(),
        },
    )
}

fn blob(access: &str, expires_at: i64) -> Value {
    login_blob(
        access,
        "refresh-not-real",
        expires_at,
        &["user:profile".to_owned()],
        Some("max"),
        None,
    )
}

fn owner() -> Owner {
    Owner {
        account_uuid: "a-1".into(),
        organization_uuid: "o-1".into(),
        ..Owner::default()
    }
}

fn route<'a>(machine: &'a str, key: &'a str, replace: bool) -> Route<'a> {
    Route {
        machine,
        public_key: key,
        profile: "work",
        from: "sender",
        replace,
    }
}

#[test]
fn opens_the_login_node_sealed_to_this_machines_device_key() {
    let (machine, device) = joiner();
    let name = login_name(&machine, "work");
    let body = golden_json(&format!("drive/{name}"));
    let (blob, owner) = open_login(&name, &body, &device).unwrap();
    assert_eq!(blob["claudeAiOauth"]["accessToken"], "test-access-not-real");
    assert_eq!(
        (
            owner.account_uuid.as_str(),
            owner.organization_uuid.as_str()
        ),
        ("a-1", "o-1")
    );
    assert!(
        open_login(&name, &body, &create_device_key().unwrap()).is_err(),
        "only its target opens it"
    );
    assert!(
        open_login("login-x-work.json", &body, &device).is_err(),
        "bound to its file name"
    );
}

#[test]
fn a_login_rust_seals_has_nodes_fields_and_a_day_to_live() {
    let node = golden_json(&format!("drive/{}", login_name(&joiner().0, "work")));
    let device = create_device_key().unwrap();
    let sealed = seal_login(
        &blob("tok", NOW + 1),
        &owner(),
        &route("m1", &device.public_key, true),
        NOW,
    )
    .unwrap();
    assert_eq!(sealed.name, "login-m1-work.json");
    let body: Value = serde_json::from_str(&sealed.text).unwrap();
    let keys = |v: &Value| v.as_object().unwrap().keys().cloned().collect::<Vec<_>>();
    assert_eq!(keys(&body), keys(&node));
    assert_eq!(keys(&body["key"]), keys(&node["key"]));
    assert_eq!(body["expiresAt"], NOW + LOGIN_TTL_MS);
    assert_eq!(body["replace"], true);
    let (opened, who) = open_login(&sealed.name, &body, &device).unwrap();
    assert_eq!(opened["claudeAiOauth"]["accessToken"], "tok");
    assert_eq!(who, owner());
    assert!(
        !sealed.text.contains("refresh-not-real"),
        "the login is not in the clear"
    );
}

#[test]
fn a_minted_login_has_the_fields_claude_code_reads() {
    let b = login_blob(
        "a",
        "r",
        123,
        &["x".into(), "y".into()],
        None,
        Some("default_claude_max_5x"),
    );
    assert_eq!(
        b,
        json!({ "claudeAiOauth": { "accessToken": "a", "refreshToken": "r", "expiresAt": 123, "scopes": ["x", "y"], "subscriptionType": null, "rateLimitTier": "default_claude_max_5x" } })
    );
}

#[test]
fn only_the_profiles_own_account_and_organisation_may_be_signed_in() {
    let want = Binding::from_value(
        &json!({ "accountUuid": "a-1", "organizationUuid": "o-1", "email": "me@example.com", "organization": "Example Inc" }),
    );
    assert_eq!(check_owner(&owner(), "work", want.as_ref()), Ok(()));
    let seat = Owner {
        organization_uuid: "o-2".into(),
        email: Some("me@example.com".into()),
        organization: Some("Personal".into()),
        ..owner()
    };
    let refused = check_owner(&seat, "work", want.as_ref()).unwrap_err();
    assert_eq!(
        refused.to_string(),
        "this login is me@example.com · Personal, not work's (me@example.com · Example Inc)"
    );
    assert_eq!(
        check_owner(&owner(), "work", None).unwrap_err().to_string(),
        "\"work\" is not bound to an account yet; sign it in on the machine that has it first"
    );
    let stranger = Owner {
        account_uuid: "a-9".into(),
        ..Owner::default()
    };
    assert!(
        check_owner(&stranger, "work", want.as_ref())
            .unwrap_err()
            .to_string()
            .starts_with("this login is another account")
    );
}

fn credentials(m: &crate::sync::testkit::Machine) -> std::path::PathBuf {
    let registry = crate::model::registry::Registry::read(&m.home.registry(), &m.user).0;
    match &registry.get("work").unwrap().kind {
        Kind::Login { dir, .. } => Path::new(dir).join(".credentials.json"),
        Kind::Local { .. } => unreachable!(),
    }
}

#[test]
fn a_round_installs_the_login_node_sealed_and_removes_it_from_the_vault() {
    let m = machine_from("n1");
    let drive = golden_drive();
    let (machine, device) = joiner();
    let local = Local::new(&m.home, &m.env);
    let files = drive.list().unwrap();
    let got = receive_logins(&drive, &files, (&machine, &[]), &device, NOW + 5000, &local).unwrap();
    assert_eq!(
        got,
        Received {
            installed: vec!["work".into()],
            ..Received::default()
        }
    );
    let text = std::fs::read_to_string(credentials(&m)).unwrap();
    assert!(
        text.ends_with("}\n") && text.contains("test-access-not-real"),
        "{text}"
    );
    #[cfg(unix)]
    assert_eq!(
        std::os::unix::fs::PermissionsExt::mode(
            &std::fs::metadata(credentials(&m)).unwrap().permissions()
        ) & 0o777,
        0o600
    );
    assert!(
        !drive.names().contains(&login_name(&machine, "work")),
        "removed once handled"
    );
}

#[test]
fn a_login_the_profile_already_holds_one_with_time_left_is_kept_unless_replacing() {
    let m = machine_from("n1");
    let (machine, device) = joiner();
    let local = Local::new(&m.home, &m.env);
    let path = credentials(&m);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, blob("held", NOW + 3_600_000).to_string()).unwrap();
    let send = |replace: bool| {
        let drive = MemoryDrive::new();
        let sealed = seal_login(
            &blob("fresh", NOW + 7_200_000),
            &owner(),
            &route(&machine, &device.public_key, replace),
            NOW,
        )
        .unwrap();
        send_login(&drive, &sealed, None).unwrap();
        receive_logins(
            &drive,
            &drive.list().unwrap(),
            (&machine, &[]),
            &device,
            NOW + 1,
            &local,
        )
        .unwrap()
    };
    assert_eq!(send(false).kept, ["work"]);
    assert!(std::fs::read_to_string(&path).unwrap().contains("held"));
    assert_eq!(send(true).installed, ["work"]);
    assert!(std::fs::read_to_string(&path).unwrap().contains("fresh"));
    // A held login that has run out is replaced even without the flag.
    std::fs::write(&path, blob("lapsed", NOW - 1).to_string()).unwrap();
    assert_eq!(send(false).installed, ["work"]);
}

#[test]
fn a_login_for_another_account_is_refused_and_removed_never_installed() {
    let m = machine_from("n1");
    let (machine, device) = joiner();
    let local = Local::new(&m.home, &m.env);
    let drive = MemoryDrive::new();
    let stranger = Owner {
        account_uuid: "a-9".into(),
        organization_uuid: "o-9".into(),
        ..Owner::default()
    };
    send_login(
        &drive,
        &seal_login(
            &blob("x", NOW + 1),
            &stranger,
            &route(&machine, &device.public_key, false),
            NOW,
        )
        .unwrap(),
        None,
    )
    .unwrap();
    let got = receive_logins(
        &drive,
        &drive.list().unwrap(),
        (&machine, &[]),
        &device,
        NOW + 1,
        &local,
    )
    .unwrap();
    assert!(got.installed.is_empty());
    assert!(
        got.failed[0]
            .1
            .starts_with("not installed: this login is another account"),
        "{:?}",
        got.failed
    );
    assert!(!credentials(&m).exists());
    assert!(drive.names().is_empty());
}

#[test]
fn what_is_expired_unreadable_for_someone_else_or_early_is_handled_as_node_handles_it() {
    let m = machine_from("n1");
    let (machine, device) = joiner();
    let local = Local::new(&m.home, &m.env);
    let drive = MemoryDrive::new();
    let other = create_device_key().unwrap();
    // Expired: removed by whoever sees it.
    send_login(
        &drive,
        &seal_login(
            &blob("x", 1),
            &owner(),
            &route(&machine, &device.public_key, false),
            NOW - 2 * LOGIN_TTL_MS,
        )
        .unwrap(),
        None,
    )
    .unwrap();
    // Not for this machine: left alone.
    send_login(
        &drive,
        &seal_login(
            &blob("x", NOW),
            &owner(),
            &route("somebody-else", &other.public_key, false),
            NOW,
        )
        .unwrap(),
        None,
    )
    .unwrap();
    // For this machine but sealed to another key: failed and removed.
    let mut torn = route(&machine, &other.public_key, false);
    torn.profile = "glm";
    send_login(
        &drive,
        &seal_login(&blob("x", NOW), &owner(), &torn, NOW).unwrap(),
        None,
    )
    .unwrap();
    // For a profile that has not arrived yet: waits.
    let mut early = route(&machine, &device.public_key, false);
    early.profile = "not-yet";
    send_login(
        &drive,
        &seal_login(&blob("x", NOW), &owner(), &early, NOW).unwrap(),
        None,
    )
    .unwrap();
    drive.plant("login-garbage.json", "not json");
    let got = receive_logins(
        &drive,
        &drive.list().unwrap(),
        (&machine, &[]),
        &device,
        NOW + 1,
        &local,
    )
    .unwrap();
    assert!(got.installed.is_empty());
    assert_eq!(got.failed.len(), 1);
    assert_eq!(got.failed[0].0, "glm");
    assert!(got.failed[0].1.starts_with("it could not be opened here"));
    assert_eq!(
        drive.names(),
        [
            "login-somebody-else-work.json".to_owned(),
            login_name(&machine, "not-yet")
        ]
    );
}

#[test]
fn a_former_machine_id_under_the_same_device_key_is_taken_as_this_machines_own() {
    let m = machine_from("n1");
    let (machine, device) = joiner();
    let local = Local::new(&m.home, &m.env);
    let drive = MemoryDrive::new();
    send_login(
        &drive,
        &seal_login(
            &blob("old-id", NOW + 1),
            &owner(),
            &route("former-id", &device.public_key, false),
            NOW,
        )
        .unwrap(),
        None,
    )
    .unwrap();
    let files = drive.list().unwrap();
    let got = receive_logins(
        &drive,
        &files,
        (&machine, &["former-id".to_owned()]),
        &device,
        NOW + 1,
        &local,
    )
    .unwrap();
    assert_eq!(got.installed, ["work"]);
    assert_eq!(device_code(&device.public_key).len(), 6);
}
