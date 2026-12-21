use std::cell::Cell;

use serde_json::json;

use super::*;
use crate::sync::crypto::{create_device_key, encode_key};
use crate::sync::devices::{Me, request_join};
use crate::sync::drive::memory::MemoryDrive;
use crate::sync::testkit::{Machine, golden_drive, golden_json, machine_from, meta, vault_key};

/// A scratch machine holding Node's machine one, with sync on and the vault key in its secret store.
fn syncing() -> Machine {
    let m = machine_from("n1");
    Secrets {
        home: &m.home,
        env: &m.env,
    }
    .write(Secret::Vault, &encode_key(&vault_key()))
    .unwrap();
    state::update(&m.home, "host", |s| {
        s.session = Some("s".into());
        s.fsm.state = FsmState::Idle;
        s.email = Some("me@example.com".into());
    })
    .unwrap();
    m
}

#[test]
fn status_is_shaped_as_nodes_api_sync_and_lists_the_other_machines() {
    let m = machine_from("n1");
    let machine_id = meta()["n1"]["machine"].as_str().unwrap().to_owned();
    state::update(&m.home, "host", |s| {
        s.devices = vec![
            json!({ "machine": machine_id, "label": "this", "at": 1 }),
            json!({ "machine": "other", "label": "Mini", "at": 2 }),
        ];
        s.pending = vec![json!({ "machine": "m3", "label": "Laptop", "code": "123456", "at": 3 })];
    })
    .unwrap();
    let status = status(&m.home).unwrap();
    assert_eq!(
        status.as_object().unwrap().keys().collect::<Vec<_>>(),
        [
            "enabled",
            "state",
            "email",
            "machine",
            "lastSync",
            "lastError",
            "keys",
            "pending",
            "conflicts",
            "machines"
        ]
    );
    assert_eq!(status["enabled"], false);
    assert_eq!(status["state"], "off");
    assert_eq!(status["keys"], 7);
    assert_eq!(
        status["machine"],
        json!({ "id": machine_id, "label": "MacBook-Pro.local" })
    );
    assert_eq!(
        status["machines"],
        json!([{ "machine": "other", "label": "Mini", "at": 2 }])
    );
    assert_eq!(status["pending"][0]["code"], "123456");
}

#[test]
fn now_refuses_when_sync_is_off_and_marks_a_missing_sign_in_as_signed_out() {
    let m = machine_from("n1");
    let drive = golden_drive();
    assert!(matches!(
        now_with(&m.home, &m.env, Some(&drive)),
        Err(SyncError::Off)
    ));
    let m = syncing();
    let error = now_with(&m.home, &m.env, None).unwrap_err();
    assert_eq!(error.to_string(), SIGNED_OUT_MESSAGE);
    let record = state::read(&m.home, "host").unwrap();
    assert_eq!(record.fsm.state, FsmState::SignedOut);
    assert_eq!(record.last_error.as_deref(), Some(SIGNED_OUT_MESSAGE));
}

#[test]
fn now_runs_a_round_and_a_failing_one_keeps_its_reason_in_the_record() {
    let m = syncing();
    let drive = golden_drive();
    let outcome = now_with(&m.home, &m.env, Some(&drive)).unwrap();
    assert!(outcome.applied.is_empty(), "{outcome:?}");
    assert_eq!(
        outcome.pushed,
        ["profile/glm", "profile/ml", "profile/work", "secret/glm"],
        "the vault's version 1 profiles and zai-kind secret, once, in this zclaude's shapes"
    );
    let again = now_with(&m.home, &m.env, Some(&drive)).unwrap();
    assert!(
        again.pushed.is_empty() && again.applied.is_empty(),
        "{again:?}"
    );
    assert!(state::read(&m.home, "host").unwrap().last_sync.is_some());
    // A vault this machine's key does not open.
    let foreign = MemoryDrive::new();
    let (keyring, _) =
        crate::sync::crypto::create_keyring("another passphrase!", "2026-12-20T09:00:00.000Z")
            .unwrap();
    foreign.plant("keyring.json", &keyring.to_string());
    foreign.plant("journal-x.json", &seal_foreign());
    let error = now_with(&m.home, &m.env, Some(&foreign)).unwrap_err();
    assert!(matches!(error, SyncError::WrongVaultKey));
    let record = state::read(&m.home, "host").unwrap();
    assert!(record.last_error.unwrap().contains("made again"));
    assert_eq!(
        record.fsm.state,
        FsmState::Idle,
        "a failed round is the watch's backoff, not a sign-out"
    );
}

fn seal_foreign() -> String {
    crate::sync::journal::seal_journal(&crate::sync::journal::Journal::empty("x", "X"), &[5_u8; 32])
        .unwrap()
}

#[test]
fn enabling_starts_a_new_session_in_idle_and_runs_the_first_round() {
    let m = machine_from("n1");
    Secrets {
        home: &m.home,
        env: &m.env,
    }
    .write(Secret::Vault, &encode_key(&vault_key()))
    .unwrap();
    let drive = golden_drive();
    let before = state::read(&m.home, "host").unwrap();
    let enabled = enable_with(&m.home, &m.env, &drive, Some("me@example.com")).unwrap();
    assert!(enabled.outcome.is_ok());
    assert!(
        enabled.service.is_err(),
        "no daemon here to install the job"
    );
    let after = state::read(&m.home, "host").unwrap();
    assert!(after.is_on());
    assert_eq!(after.email.as_deref(), Some("me@example.com"));
    assert_ne!(after.session, before.session);
    assert_eq!(after.machine, before.machine);
    assert_eq!(enabled.machine, after.machine);
    let second = enable_with(&m.home, &m.env, &drive, None).unwrap();
    assert!(second.outcome.is_ok());
    assert_ne!(
        state::read(&m.home, "host").unwrap().session,
        after.session,
        "every `sync on` is a new session"
    );
}

#[test]
fn off_leaves_the_vault_forgets_every_secret_and_gives_the_machine_a_new_id() {
    let m = syncing();
    let secrets = Secrets {
        home: &m.home,
        env: &m.env,
    };
    secrets.write(Secret::Google, "{}").unwrap();
    let drive = golden_drive();
    let machine_id = state::read(&m.home, "host").unwrap().machine;
    let revoked = Cell::new(0);
    let left = off_with(
        &m.home,
        &m.env,
        OffOptions::default(),
        Some(&drive),
        &|| revoked.set(revoked.get() + 1),
    )
    .unwrap();
    assert_eq!(left.warnings, Vec::<String>::new());
    assert_eq!(revoked.get(), 1, "the sign-in is revoked at Google");
    assert!(!drive.names().contains(&format!("device-{machine_id}.json")));
    assert!(
        drive
            .names()
            .contains(&format!("journal-{machine_id}.json")),
        "its journal stays unless asked"
    );
    for which in [Secret::Google, Secret::Vault, Secret::Device] {
        assert_eq!(secrets.read(which).unwrap(), None);
    }
    assert!(!own_journal_path(&m.home).exists());
    let record = state::read(&m.home, "host").unwrap();
    assert_ne!(record.machine, machine_id);
    assert!(!record.is_on() && record.applied.is_empty() && record.email.is_none());
}

#[test]
fn forget_also_deletes_the_journal_and_erase_needs_a_yes_and_deletes_everything() {
    let m = syncing();
    let drive = golden_drive();
    let machine_id = state::read(&m.home, "host").unwrap().machine;
    let left = off_with(
        &m.home,
        &m.env,
        OffOptions {
            forget: true,
            ..OffOptions::default()
        },
        Some(&drive),
        &|| {},
    )
    .unwrap();
    assert!(left.journal_deleted);
    assert!(
        !drive
            .names()
            .contains(&format!("journal-{machine_id}.json"))
    );

    let m = syncing();
    let drive = golden_drive();
    let refused = off_with(
        &m.home,
        &m.env,
        OffOptions {
            erase: true,
            ..OffOptions::default()
        },
        Some(&drive),
        &|| {},
    );
    assert!(refused.unwrap_err().to_string().contains("needs --yes"));
    assert!(
        !drive.names().is_empty() && state::read(&m.home, "host").unwrap().is_on(),
        "nothing was done"
    );
    let left = off_with(
        &m.home,
        &m.env,
        OffOptions {
            erase: true,
            yes: true,
            ..OffOptions::default()
        },
        Some(&drive),
        &|| {},
    )
    .unwrap();
    assert!(left.erased);
    assert!(drive.names().is_empty());
}

#[test]
fn off_without_a_sign_in_still_clears_this_machine_and_says_what_it_could_not_delete() {
    let m = syncing();
    let left = off_with(
        &m.home,
        &m.env,
        OffOptions {
            forget: true,
            ..OffOptions::default()
        },
        None,
        &|| {},
    )
    .unwrap();
    assert_eq!(left.warnings.len(), 1);
    assert!(left.warnings[0].contains("not signed in"));
    assert!(!state::read(&m.home, "host").unwrap().is_on());
    let quiet = off_with(&m.home, &m.env, OffOptions::default(), None, &|| {}).unwrap();
    assert!(quiet.warnings.is_empty());
}

#[test]
fn off_waits_for_a_round_in_flight_and_gives_up_busy() {
    let m = syncing();
    let _round = Lock::acquire(
        &state::lock_path(&m.home),
        Policy {
            timeout: std::time::Duration::from_millis(50),
            ..Policy::SYNC
        },
    )
    .unwrap();
    let busy = Lock::acquire(
        &state::lock_path(&m.home),
        Policy {
            timeout: std::time::Duration::from_millis(100),
            ..Policy::SYNC
        },
    );
    assert!(busy.is_err());
}

fn ask_to_join(
    drive: &MemoryDrive,
    machine: &str,
    label: &str,
) -> crate::sync::devices::JoinRequest {
    let key = create_device_key().unwrap();
    request_join(
        drive,
        &Me {
            machine: machine.into(),
            label: label.into(),
            public_key: key.public_key,
        },
        now_ms(),
    )
    .unwrap()
}

#[test]
fn approving_names_the_request_checks_it_is_the_one_compared_and_gives_the_key() {
    let m = syncing();
    let drive = MemoryDrive::new();
    let first = ask_to_join(&drive, "m-one", "Laptop");
    let key = vault_key();
    assert!(matches!(
        approve_with(&m.home, &drive, &key, Some("nobody"), None).unwrap(),
        Approved::Nobody
    ));
    // Not the request whose code was compared.
    match approve_with(
        &m.home,
        &drive,
        &key,
        Some("Laptop"),
        Some("another-request-id"),
    )
    .unwrap()
    {
        Approved::Done(Approval::Changed, request) => assert_eq!(request.machine, "m-one"),
        other => panic!("{other:?}"),
    }
    match approve_with(
        &m.home,
        &drive,
        &key,
        Some("m-one"),
        Some(&first.request_id),
    )
    .unwrap()
    {
        Approved::Done(Approval::Granted, request) => assert_eq!(request.code, first.code),
        other => panic!("{other:?}"),
    }
    assert!(drive.names().contains(&"grant-m-one.json".to_owned()));
    // Two are asking and none is named: the person must say which.
    let drive = MemoryDrive::new();
    ask_to_join(&drive, "a", "A");
    ask_to_join(&drive, "b", "B");
    match approve_with(&m.home, &drive, &key, None, None).unwrap() {
        Approved::Several(waiting) => assert_eq!(waiting.len(), 2),
        other => panic!("{other:?}"),
    }
    // One asking and none named: that one.
    let drive = MemoryDrive::new();
    ask_to_join(&drive, "only", "Only");
    assert!(matches!(
        approve_with(&m.home, &drive, &key, None, None).unwrap(),
        Approved::Done(Approval::Granted, _)
    ));
}

#[test]
fn requests_are_listed_live_without_this_machines_own() {
    let m = syncing();
    let machine_id = state::read(&m.home, "host").unwrap().machine;
    let drive = MemoryDrive::new();
    ask_to_join(&drive, &machine_id, "me");
    ask_to_join(&drive, "other", "Other");
    let listed = requests_with(&m.home, &drive).unwrap();
    assert_eq!(
        listed
            .iter()
            .map(|p| p.machine.as_str())
            .collect::<Vec<_>>(),
        ["other"]
    );
    assert!(golden_json("n1/sync/state.json").is_object());
}
