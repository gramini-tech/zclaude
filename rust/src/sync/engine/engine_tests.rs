use serde_json::json;

use crate::model::registry::Registry;

use super::*;
use crate::sync::collate::hash_of;
use crate::sync::drive::memory::MemoryDrive;
use crate::sync::journal::Stamp;
use crate::sync::testkit::{
    Machine, fake_daemon_with_profiles, golden_drive, golden_json, golden_text, machine,
    machine_from, meta, vault_key,
};

const NOW: i64 = 1_797_757_200_000;

fn winner(value: Value, wall: i64) -> Winner {
    Winner {
        h: Stamp {
            wall,
            counter: 0,
            machine: "other".into(),
        },
        value,
        machine: "other".into(),
    }
}

fn agreed(value: &Value, wall: i64) -> Agreed {
    Agreed {
        h: Stamp {
            wall,
            counter: 0,
            machine: "other".into(),
        }
        .to_value(),
        hash: hash_of(value),
    }
}

fn decision(
    key: &str,
    remote: Option<&Winner>,
    mine: &Value,
    agreed: Option<&Agreed>,
) -> Option<Action> {
    decide(&Case {
        key,
        winner: remote,
        mine,
        agreed,
        mine_secret: None,
        winner_secret: None,
    })
}

#[test]
fn nothing_here_and_nothing_or_a_deletion_there_is_nothing_to_do() {
    assert_eq!(decision("k", None, &Value::Null, None), None);
    assert_eq!(
        decision("k", Some(&winner(Value::Null, 1)), &Value::Null, None),
        None
    );
}

#[test]
fn equal_values_agree_once_and_then_stay_quiet() {
    let v = json!({ "a": 1 });
    let w = winner(v.clone(), 5);
    assert_eq!(decision("k", Some(&w), &v, None), Some(Action::Agree));
    assert_eq!(
        decision("k", Some(&w), &v, Some(&agreed(&v, 4))),
        Some(Action::Agree),
        "a stamp it has not agreed at"
    );
    assert_eq!(decision("k", Some(&w), &v, Some(&agreed(&v, 5))), None);
    // Key order does not make values differ.
    assert_eq!(
        decision(
            "k",
            Some(&winner(json!({ "b": 1, "a": 2 }), 5)),
            &json!({ "a": 2, "b": 1 }),
            None
        ),
        Some(Action::Agree)
    );
}

#[test]
fn a_value_only_here_is_pushed() {
    assert_eq!(decision("k", None, &json!(1), None), Some(Action::Push));
}

#[test]
fn joining_takes_the_vaults_value_and_pushes_over_a_deletion_it_never_saw() {
    assert_eq!(
        decision("k", Some(&winner(json!(2), 5)), &Value::Null, None),
        Some(Action::Apply)
    );
    assert_eq!(
        decision("k", Some(&winner(json!(2), 5)), &json!(1), None),
        Some(Action::Apply)
    );
    assert_eq!(
        decision("k", Some(&winner(Value::Null, 5)), &json!(1), None),
        Some(Action::Push)
    );
}

#[test]
fn joining_moves_a_same_named_profile_of_another_account_aside() {
    let mine = json!({ "provider": "anthropic", "account": { "accountUuid": "a-1", "organizationUuid": "o-1" } });
    let theirs = json!({ "provider": "anthropic", "account": { "accountUuid": "a-2", "organizationUuid": "o-1" } });
    assert_eq!(
        decision(
            "profile/work",
            Some(&winner(theirs.clone(), 5)),
            &mine,
            None
        ),
        Some(Action::Rename)
    );
    // The same account in another organisation is another account.
    let other_org = json!({ "provider": "anthropic", "account": { "accountUuid": "a-1", "organizationUuid": "o-2" } });
    assert_eq!(
        decision("profile/work", Some(&winner(other_org, 5)), &mine, None),
        Some(Action::Rename)
    );
    let same = json!({ "provider": "anthropic", "label": "x", "account": { "accountUuid": "a-1", "organizationUuid": "o-1" } });
    assert_eq!(
        decision("profile/work", Some(&winner(same, 5)), &mine, None),
        Some(Action::Apply)
    );
    // Only profiles are renamed; any other key just takes the vault's value.
    assert_eq!(
        decision("router", Some(&winner(theirs, 5)), &mine, None),
        Some(Action::Apply)
    );
}

#[test]
fn a_zai_profile_is_told_by_its_email_which_travels_in_its_secret() {
    let profile = json!({ "provider": "zai" });
    let a = json!({ "kind": "zai", "email": "a@example.com" });
    let b = json!({ "kind": "zai", "email": "b@example.com" });
    let case = |mine_secret: &Value, winner_secret: &Value| {
        let w = winner(json!({ "provider": "zai", "label": "x" }), 5);
        decide(&Case {
            key: "profile/glm",
            winner: Some(&w),
            mine: &profile,
            agreed: None,
            mine_secret: Some(mine_secret),
            winner_secret: Some(winner_secret),
        })
    };
    assert_eq!(case(&a, &b), Some(Action::Rename));
    assert_eq!(case(&a, &a), Some(Action::Apply));
    assert_eq!(
        profile_identity(
            &json!({ "provider": "local", "server": { "url": "u", "model": { "id": "m" } } }),
            None
        )
        .as_deref(),
        Some("u|m")
    );
    assert_eq!(
        profile_identity(
            &json!({ "provider": "vllm", "url": "http://u", "model": { "id": "m" } }),
            None
        )
        .as_deref(),
        Some("http://u|m"),
        "a value an earlier cdeck wrote to the vault, read through the converter"
    );
    assert_eq!(profile_identity(&json!({ "provider": "zai" }), None), None);
    assert_eq!(
        profile_identity(
            &json!({ "provider": "google", "identity": "google:my-project-1" }),
            None
        )
        .as_deref(),
        Some("google:my-project-1"),
        "a Google profile is its project"
    );
    assert_eq!(
        profile_identity(
            &json!({ "provider": "anthropic", "login": { "account": null } }),
            None
        ),
        None
    );
}

#[test]
fn after_an_agreement_only_what_changed_is_acted_on() {
    let old = json!(1);
    let known = agreed(&old, 5);
    let same_stamp = winner(old.clone(), 5);
    // Nothing changed anywhere.
    assert_eq!(decision("k", Some(&same_stamp), &old, Some(&known)), None);
    // Changed here only.
    assert_eq!(
        decision("k", Some(&same_stamp), &json!(2), Some(&known)),
        Some(Action::Push)
    );
    // Changed there only: a new stamp and value.
    assert_eq!(
        decision("k", Some(&winner(json!(3), 9)), &old, Some(&known)),
        Some(Action::Apply)
    );
    assert_eq!(
        decision("k", Some(&winner(Value::Null, 9)), &old, Some(&known)),
        Some(Action::Apply),
        "a deletion elsewhere"
    );
}

#[test]
fn when_both_changed_this_machines_change_wins_except_a_deletion_against_an_edit() {
    let known = agreed(&json!(1), 5);
    assert_eq!(
        decision("k", Some(&winner(json!(3), 9)), &json!(2), Some(&known)),
        Some(Action::Push)
    );
    assert_eq!(
        decision("k", Some(&winner(Value::Null, 9)), &json!(2), Some(&known)),
        Some(Action::Push)
    );
    assert_eq!(
        decision("k", Some(&winner(json!(3), 9)), &Value::Null, Some(&known)),
        Some(Action::Apply)
    );
}

#[test]
fn keys_are_applied_profiles_first_then_secrets_router_active_and_pins() {
    let mut keys = [
        "pin/~/a",
        "active",
        "router",
        "secret/x",
        "profile/x",
        "future",
    ];
    keys.sort_by_key(|k| rank_of(k));
    assert_eq!(
        keys,
        [
            "profile/x",
            "secret/x",
            "router",
            "active",
            "pin/~/a",
            "future"
        ]
    );
}

fn round_for<'a>(m: &'a Machine, now: &'a dyn Fn() -> i64, key: Option<Key>) -> Round<'a> {
    Round {
        home: &m.home,
        env: &m.env,
        now,
        vault_key: key,
    }
}

fn applied_of(home: &Home) -> Value {
    serde_json::to_value(
        crate::sync::state::read(home, "x")
            .unwrap()
            .applied
            .iter()
            .map(|(k, a)| (k.clone(), json!({ "h": a.h, "hash": a.hash })))
            .collect::<serde_json::Map<_, _>>(),
    )
    .unwrap()
}

/// The agreements with Node's vault: every key at Node's stamp; the hash Node recorded for
/// everything but a profile (pushed in the registry's version 2) and a secret (pushed as
/// `{kind: "key", provider, ...}`).
fn agreed_as_node(home: &Home) {
    let node = golden_json("n2/sync/state.json");
    let mine = applied_of(home);
    assert_eq!(
        mine.as_object().unwrap().keys().collect::<Vec<_>>(),
        node["applied"]
            .as_object()
            .unwrap()
            .keys()
            .collect::<Vec<_>>(),
        "the same keys"
    );
    for (key, agreed) in node["applied"].as_object().unwrap() {
        if key.starts_with("profile/") || key.starts_with("secret/") {
            assert_ne!(
                mine[key]["hash"], agreed["hash"],
                "{key}: pushed in this cdeck's shape"
            );
        } else {
            assert_eq!(
                mine[key]["hash"], agreed["hash"],
                "{key}: as Node recorded it"
            );
        }
    }
}

#[test]
fn a_round_on_what_node_left_applies_nothing_and_once_pushes_the_profiles_as_the_registry_writes_them()
 {
    let m = machine_from("n1");
    let drive = golden_drive();
    let now = || NOW + 10_000;
    let mut local = Local::new(&m.home, &m.env);
    let outcome = sync_round(&drive, &round_for(&m, &now, Some(vault_key())), &mut local).unwrap();
    assert!(
        outcome.applied.is_empty() && outcome.conflicts.is_empty(),
        "{outcome:?}"
    );
    assert_eq!(
        outcome.pushed,
        ["profile/glm", "profile/ml", "profile/work", "secret/glm"],
        "the vault holds version 1 records and a zai-kind secret; this cdeck's shapes are pushed once"
    );
    agreed_as_node(&m.home);
    let state = crate::sync::state::read(&m.home, "x").unwrap();
    assert_eq!(state.devices.len(), 2, "both machines in the vault");
    assert_eq!(state.last_sync.as_deref(), Some("2026-12-20T09:00:10.000Z"));
    assert!(state.last_error.is_none());
    // The clock is this machine's own, moved by what it pushed.
    let node = golden_json("n1/sync/state.json");
    assert_eq!(
        state.clock.as_ref().map(|c| c.machine.as_str()),
        crate::sync::journal::Stamp::from_value(&node["clock"])
            .as_ref()
            .map(|c| c.machine.as_str()),
        "the same machine's clock"
    );
    assert_eq!(
        outcome.machines.len(),
        1,
        "no other machine's journal but its own"
    );
    assert_ne!(
        std::fs::read_to_string(own_journal_path(&m.home)).unwrap(),
        golden_text("n1/sync/journal.json"),
        "the journal carries the pushed profiles"
    );
}

#[test]
fn a_new_machine_takes_everything_node_pushed_and_ends_in_the_state_node_ended_in() {
    let m = machine();
    std::fs::create_dir_all(m.user.join("proj")).unwrap();
    let (client, calls) = fake_daemon_with_profiles(m.home.root());
    let mut local = Local::new(&m.home, &m.env);
    local.daemon = Some(client);
    let drive = golden_drive();
    let now = || NOW + 10_000;
    let outcome = sync_round(&drive, &round_for(&m, &now, Some(vault_key())), &mut local).unwrap();
    assert!(outcome.pushed.is_empty(), "{outcome:?}");
    // What it agreed is what Node wrote: every stamp and hash is the one Node recorded.
    let node = golden_json("n2/sync/state.json");
    assert_eq!(applied_of(&m.home), node["applied"]);
    let said = outcome.applied.join("\n");
    for line in [
        "glm added",
        "ml added",
        "work added",
        "glm's zai key stored",
        "router table updated",
        "new sessions start on work",
        "~/proj pinned to glm",
    ] {
        assert!(said.contains(line), "{line} in\n{said}");
    }
    assert!(
        said.contains("(from MacBook-Pro.local)") || said.contains("(from "),
        "{said}"
    );
    // Files as Node's second machine wrote them.
    assert_eq!(
        std::fs::read_to_string(m.home.route_table()).unwrap(),
        golden_text("n2/router.json")
    );
    let accounts: Value = serde_json::from_str(
        &std::fs::read_to_string(m.home.root().join("accounts.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(accounts["active"], "work");
    assert_eq!(
        accounts["pins"]
            .as_object()
            .unwrap()
            .values()
            .next()
            .unwrap(),
        "glm"
    );
    let key =
        std::fs::read_to_string(m.home.root().join("profiles/glm/zai-credentials.json")).unwrap();
    assert!(key.contains("zai-test-key-not-real"));
    assert_eq!(
        calls
            .lock()
            .unwrap()
            .iter()
            .filter(|c| c.0 == "POST")
            .count(),
        3,
        "three profiles created through the daemon"
    );
    // The next round pushes what it was given in the registry's version 2; the one after has
    // nothing to do.
    let again = sync_round(&drive, &round_for(&m, &now, Some(vault_key())), &mut local).unwrap();
    assert!(again.applied.is_empty(), "{again:?}");
    assert_eq!(
        again.pushed,
        ["profile/glm", "profile/ml", "profile/work", "secret/glm"],
        "{again:?}"
    );
    let quiet = sync_round(&drive, &round_for(&m, &now, Some(vault_key())), &mut local).unwrap();
    assert!(
        quiet.applied.is_empty() && quiet.pushed.is_empty(),
        "{quiet:?}"
    );
    assert_eq!(
        drive
            .names()
            .iter()
            .filter(|n| n.starts_with("device-"))
            .count(),
        3,
        "this machine recorded itself"
    );
}

fn write_profile(m: &Machine, name: &str) {
    let dir = m.home.root().join("profiles").join(name).join("home");
    let entry = json!({
        "name": name, "provider": "anthropic",
        "login": { "dir": dir.display().to_string(), "share": { "config": true, "history": true }, "account": null },
        "createdAt": "2026-12-20T09:00:00.000Z",
    });
    let file = m.home.registry();
    let mut registry: Value = std::fs::read_to_string(&file)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_else(|| json!({ "version": 2, "profiles": {} }));
    registry["profiles"][name] = entry;
    std::fs::write(file, registry.to_string()).unwrap();
}

fn drive_with_keyring() -> MemoryDrive {
    let drive = MemoryDrive::new();
    drive.plant("keyring.json", &golden_text("drive/keyring.json"));
    drive
}

/// One round on `m`, its profile changes going to a stand-in daemon that keeps `profiles.json`.
fn run(m: &Machine, drive: &MemoryDrive, now: i64) -> Outcome {
    let clock = move || now;
    let mut local = Local::new(&m.home, &m.env);
    local.daemon = Some(fake_daemon_with_profiles(m.home.root()).0);
    sync_round(drive, &round_for(m, &clock, Some(vault_key())), &mut local).unwrap()
}

fn set_router(m: &Machine, burst: i64) {
    std::fs::write(
        m.home.route_table(),
        json!({ "_readme": ["r"], "burst": { "maxAttempts": burst } }).to_string(),
    )
    .unwrap();
}

fn registry_names(m: &Machine) -> Vec<String> {
    let text = std::fs::read_to_string(m.home.registry()).unwrap_or_default();
    let value: Value = serde_json::from_str(&text).unwrap_or(json!({ "profiles": {} }));
    value["profiles"]
        .as_object()
        .map(|p| p.keys().cloned().collect())
        .unwrap_or_default()
}

#[test]
fn two_rust_machines_converge_and_a_deletion_travels_as_a_tombstone() {
    let drive = drive_with_keyring();
    let (a, b) = (machine(), machine());
    write_profile(&a, "work");
    set_router(&a, 4);
    let first = run(&a, &drive, NOW);
    assert_eq!(first.pushed, ["profile/work", "router"]);
    let joined = run(&b, &drive, NOW + 1000);
    assert!(
        joined.applied.iter().any(|l| l.starts_with("work added")),
        "{joined:?}"
    );
    assert_eq!(registry_names(&b), ["work"]);
    assert_eq!(
        std::fs::read_to_string(b.home.route_table())
            .unwrap()
            .contains("\"maxAttempts\": 4"),
        true
    );
    // A deletes the profile; its next round pushes a tombstone; B removes it.
    std::fs::write(
        a.home.registry(),
        json!({ "version": 1, "profiles": {} }).to_string(),
    )
    .unwrap();
    let deleted = run(&a, &drive, NOW + 2000);
    assert_eq!(deleted.pushed, ["profile/work"]);
    let journal = open_journal(
        &drive
            .text(&format!(
                "journal-{}.json",
                crate::sync::state::read(&a.home, "x").unwrap().machine
            ))
            .unwrap(),
        &vault_key(),
    )
    .unwrap();
    assert_eq!(
        journal
            .entries
            .iter()
            .find(|(k, _)| k == "profile/work")
            .unwrap()
            .1
            .value,
        Value::Null
    );
    let followed = run(&b, &drive, NOW + 3000);
    assert!(
        followed
            .applied
            .iter()
            .any(|l| l.starts_with("work removed")),
        "{followed:?}"
    );
    assert!(registry_names(&b).is_empty());
    // Settled: nobody has anything more to say.
    assert_eq!(
        run(&a, &drive, NOW + 4000).pushed.len() + run(&b, &drive, NOW + 5000).pushed.len(),
        0
    );
}

#[test]
fn a_change_here_and_a_change_there_keeps_this_machines_and_says_so() {
    let drive = drive_with_keyring();
    let (a, b) = (machine(), machine());
    set_router(&a, 4);
    run(&a, &drive, NOW);
    run(&b, &drive, NOW + 1000);
    set_router(&a, 5);
    run(&a, &drive, NOW + 2000);
    set_router(&b, 9);
    let outcome = run(&b, &drive, NOW + 3000);
    assert_eq!(outcome.pushed, ["router"]);
    assert_eq!(outcome.conflicts, ["router"]);
    // B's value now outranks A's: A takes it.
    let back = run(&a, &drive, NOW + 4000);
    assert!(
        back.applied
            .iter()
            .any(|l| l.starts_with("router table updated")),
        "{back:?}"
    );
    assert!(
        std::fs::read_to_string(a.home.route_table())
            .unwrap()
            .contains("\"maxAttempts\": 9")
    );
}

#[test]
fn a_same_named_profile_of_another_account_is_kept_beside_the_vaults() {
    let drive = drive_with_keyring();
    let (a, b) = (machine(), machine());
    write_profile(&a, "work");
    let bind = |m: &Machine, uuid: &str| {
        let mut registry: Value =
            serde_json::from_str(&std::fs::read_to_string(m.home.registry()).unwrap()).unwrap();
        registry["profiles"]["work"]["login"]["account"] =
            json!({ "accountUuid": uuid, "organizationUuid": "o" });
        std::fs::write(m.home.registry(), registry.to_string()).unwrap();
    };
    bind(&a, "a-1");
    run(&a, &drive, NOW);
    write_profile(&b, "work");
    bind(&b, "a-2");
    let outcome = run(&b, &drive, NOW + 1000);
    assert!(
        outcome
            .applied
            .iter()
            .any(|l| l.contains("here was another account; kept as work-")),
        "{:?}",
        outcome.applied
    );
    assert_eq!(registry_names(&b).len(), 2);
    // The moved-aside profile is then this machine's own to push, with the vault's in version 2.
    let next = run(&b, &drive, NOW + 2000);
    assert!(
        next.pushed
            .iter()
            .any(|key| key.starts_with("profile/work-")),
        "{next:?}"
    );
    let quiet = run(&b, &drive, NOW + 3000);
    assert!(quiet.pushed.is_empty(), "{quiet:?}");
}

#[test]
fn a_journal_that_will_not_open_is_skipped_but_a_vault_made_again_is_named() {
    let drive = drive_with_keyring();
    let a = machine();
    write_profile(&a, "work");
    drive.plant("journal-torn.json", "{ not json");
    let outcome = run(&a, &drive, NOW);
    assert_eq!(
        outcome.pushed,
        ["profile/work"],
        "the torn one does not stop the round"
    );
    // Every other journal fails under this key, and the keyring is not this key's: the vault was made again.
    let drive = MemoryDrive::new();
    let (keyring, _) =
        crate::sync::crypto::create_keyring("a different passphrase!", "2026-12-20T09:00:00.000Z")
            .unwrap();
    drive.plant("keyring.json", &keyring.to_string());
    let (other_key, _) = (vault_key(), ());
    let foreign = Journal::empty("foreign", "F");
    drive.plant(
        "journal-foreign.json",
        &seal_journal(&foreign, &[3_u8; 32]).unwrap(),
    );
    let clock = || NOW;
    let mut local = Local::new(&a.home, &a.env);
    let error =
        sync_round(&drive, &round_for(&a, &clock, Some(other_key)), &mut local).unwrap_err();
    assert!(matches!(error, SyncError::WrongVaultKey), "{error}");
}

#[test]
fn a_round_without_a_stored_vault_key_or_with_another_round_running_says_so() {
    let m = machine();
    let drive = drive_with_keyring();
    let clock = || NOW;
    let mut local = Local::new(&m.home, &m.env);
    let error = sync_round(&drive, &round_for(&m, &clock, None), &mut local).unwrap_err();
    assert!(error.to_string().contains("not 32 bytes"), "{error}");
    // The vault key in the secret store is used when none is given.
    Secrets {
        home: &m.home,
        env: &m.env,
    }
    .write(
        Secret::Vault,
        &crate::sync::crypto::encode_key(&vault_key()),
    )
    .unwrap();
    assert!(sync_round(&drive, &round_for(&m, &clock, None), &mut local).is_ok());
    let _held = Lock::acquire(&lock_path(&m.home), Policy::SYNC).unwrap();
    let busy = Lock::acquire(
        &lock_path(&m.home),
        Policy {
            timeout: std::time::Duration::from_millis(100),
            ..Policy::SYNC
        },
    );
    assert!(busy.is_err());
}

#[test]
fn a_round_that_cannot_apply_stops_before_pushing_anything() {
    let drive = drive_with_keyring();
    let a = machine();
    write_profile(&a, "work");
    run(&a, &drive, NOW);
    let b = machine();
    write_profile(&b, "mine-only");
    // B has no daemon to take the profile `work`: the round fails and B's own profile is not pushed.
    let clock = || NOW + 1000;
    let mut local = Local::new(&b.home, &b.env);
    let error = sync_round(
        &drive,
        &round_for(&b, &clock, Some(vault_key())),
        &mut local,
    )
    .unwrap_err();
    assert!(error.to_string().contains("through the daemon"), "{error}");
    let machine_b = crate::sync::state::read(&b.home, "x").unwrap().machine;
    assert!(drive.text(&format!("journal-{machine_b}.json")).is_none());
    assert!(meta()["fixedNow"].is_number());
}

/// A Google profile and its key on `m`, as `account add` makes them.
fn add_google(m: &Machine, name: &str, key: &str) {
    use crate::accounts::{clock::Now, model_account};
    let mut registry = Registry::read(&m.home.registry(), std::path::Path::new("/")).0;
    model_account::add(
        &m.home,
        &m.env,
        &crate::model::keychain::SystemKeychain,
        &mut registry,
        &model_account::New {
            name: name.to_owned(),
            provider: crate::providers::ProviderId::Google,
            way: None,
            asked: [("project".to_owned(), "my-project-1".to_owned())].into(),
            limits: json!({ "plan": "metered", "dailyBudgetUsd": 5 }),
            api_key: key.to_owned(),
            email: "me@example.com".to_owned(),
        },
        Now::real(),
    )
    .unwrap();
}

fn key_of(m: &Machine, name: &str) -> Option<String> {
    crate::accounts::store::load_key(
        &m.home,
        name,
        &m.env,
        &crate::model::keychain::SystemKeychain,
    )
    .unwrap()
    .map(|k| k.api_key)
}

#[test]
fn a_google_profile_syncs_with_its_key_and_its_removal_takes_the_key_away() {
    let drive = drive_with_keyring();
    let (a, b) = (machine(), machine());
    add_google(&a, "research", "AIza-test-key-not-real");
    let first = run(&a, &drive, NOW);
    assert_eq!(first.pushed, ["profile/research", "secret/research"]);
    let joined = run(&b, &drive, NOW + 1000);
    assert!(
        joined
            .applied
            .iter()
            .any(|l| l.starts_with("research added"))
            && joined
                .applied
                .iter()
                .any(|l| l.starts_with("research's google key stored")),
        "{joined:?}"
    );
    // The record is a version 2 google profile as the owner's other machine holds it.
    let registry = Registry::read(&b.home.registry(), std::path::Path::new("/")).0;
    let record = registry.get("research").unwrap().to_value();
    assert_eq!(record["provider"], "google");
    assert_eq!(record["identity"], "google:my-project-1");
    assert_eq!(record["limits"]["plan"], "metered");
    assert_eq!(record["roles"], json!(["researcher"]));
    assert!(
        record.get("login").is_none(),
        "a key has no config directory"
    );
    assert_eq!(
        key_of(&b, "research").as_deref(),
        Some("AIza-test-key-not-real")
    );
    assert_eq!(
        run(&a, &drive, NOW + 2000).pushed.len() + run(&b, &drive, NOW + 3000).pushed.len(),
        0,
        "settled"
    );
    // A removes the key's profile; B follows and its key goes.
    let mut gone = Registry::read(&a.home.registry(), std::path::Path::new("/")).0;
    gone.remove("research");
    crate::accounts::create::save_registry(&a.home, &gone).unwrap();
    crate::accounts::store::delete_key(
        &a.home,
        &gone,
        "research",
        &a.env,
        &crate::model::keychain::SystemKeychain,
    );
    let deleted = run(&a, &drive, NOW + 4000);
    assert_eq!(deleted.pushed, ["profile/research", "secret/research"]);
    let followed = run(&b, &drive, NOW + 5000);
    assert!(
        followed
            .applied
            .iter()
            .any(|l| l.starts_with("research removed")),
        "{followed:?}"
    );
    assert_eq!(
        key_of(&b, "research"),
        None,
        "the key went with its profile"
    );
}

#[test]
fn an_anthropic_profile_syncs_without_any_credential_in_the_vault() {
    let drive = drive_with_keyring();
    let a = machine();
    write_profile(&a, "work");
    let dir = a.home.root().join("profiles/work/home");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join(".credentials.json"),
        r#"{"claudeAiOauth":{"accessToken":"sk-ant-oat-SECRET-ACCESS","refreshToken":"sk-ant-ort-SECRET-REFRESH"}}"#,
    )
    .unwrap();
    add_google(&a, "research", "AIza-test-key-not-real");
    let outcome = run(&a, &drive, NOW);
    assert_eq!(
        outcome.pushed,
        ["profile/research", "profile/work", "secret/research"]
    );
    // Everything on the vault, serialised and opened.
    let mut wire = String::new();
    for name in drive.names() {
        let text = drive.text(&name).unwrap();
        wire.push_str(&text);
        if name.starts_with("journal-") {
            for (key, entry) in open_journal(&text, &vault_key()).unwrap().entries {
                wire.push_str(&key);
                wire.push_str(&entry.value.to_string());
            }
        }
    }
    assert!(
        !wire.contains("SECRET-ACCESS") && !wire.contains("SECRET-REFRESH"),
        "{wire}"
    );
    assert!(
        wire.contains("AIza-test-key-not-real"),
        "the key is in the opened journal"
    );
}
