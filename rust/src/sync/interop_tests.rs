//! What Rust writes, Node opens: a vault a Rust machine pushed to, with a join approved and a login
//! sealed, handed to Node's own code (`rust/goldens/sync-writers.mjs --verify`), which opens every
//! file, checks every hash, reads the state file, and runs a Node round on a new machine to apply it.

use std::process::Command;

use serde_json::json;

use crate::sync::collate::hash_of;
use crate::sync::config::{paths, watch};
use crate::sync::crypto::{create_device_key, encode_key};
use crate::sync::devices::{Approval, Me, approve, pending_requests, request_join};
use crate::sync::drive::Drive;
use crate::sync::drive::memory::MemoryDrive;
use crate::sync::engine::{Round, sync_round};
use crate::sync::local::Local;
use crate::sync::remote_login::{Owner, Route, login_blob, seal_login, send_login};
use crate::sync::state;
use crate::sync::testkit::{
    Machine, fake_daemon_with_profiles, golden_text, machine, meta, vault_key,
};

const NOW: i64 = 1_797_757_200_000;

fn script() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("goldens/sync-writers.mjs")
}

fn node_verify(dir: &std::path::Path) -> std::process::Output {
    let scratch = tempfile::tempdir().unwrap();
    let out = Command::new("node")
        .arg(script())
        .arg("--verify")
        .arg(dir)
        .env("HOME", scratch.path())
        .env("ZCLAUDE_HOME", scratch.path().join(".zclaude"))
        .output()
        .expect("node is needed to check the interop (it is a build and test tool, never run by zclaude itself)");
    out
}

fn rust_machine() -> Machine {
    let m = machine();
    let dir = m.home.root().join("profiles/work/home");
    let registry = json!({
        "version": 1,
        "profiles": { "work": {
            "name": "work", "provider": "anthropic", "dir": dir.display().to_string(),
            "share": { "config": true, "history": false }, "createdAt": "2026-12-20T09:00:00.000Z", "label": "Work",
            "account": { "accountUuid": "a-1", "organizationUuid": "o-1", "email": "me@example.com", "organization": "Example Inc", "boundAt": "2026-12-01T00:00:00.000Z" },
        } },
    });
    std::fs::write(m.home.registry(), registry.to_string()).unwrap();
    std::fs::write(
        m.home.route_table(),
        json!({ "_readme": ["r"], "burst": { "maxWaitMs": 5, "maxAttempts": 4, "Zed": 1, "alpha": 2, "10": "ten", "9": "nine" }, "Mixed": { "b": 1, "B": 2, "a": 3, "A": 4 } })
            .to_string(),
    )
    .unwrap();
    std::fs::write(
        m.home.root().join("accounts.json"),
        json!({ "active": "work", "since": null, "pins": {} }).to_string(),
    )
    .unwrap();
    m
}

#[test]
fn node_opens_and_applies_what_a_rust_machine_pushed_approved_and_sealed() {
    let m = rust_machine();
    let drive = MemoryDrive::new();
    drive.plant("keyring.json", &golden_text("drive/keyring.json"));
    let clock = || NOW;
    let mut local = Local::new(&m.home, &m.env);
    local.daemon = Some(fake_daemon_with_profiles(m.home.root()).0);
    let outcome = sync_round(
        &drive,
        &Round {
            home: &m.home,
            env: &m.env,
            now: &clock,
            vault_key: Some(vault_key()),
        },
        &mut local,
    )
    .unwrap();
    assert_eq!(outcome.pushed, ["profile/work", "router", "active"]);
    let record = state::read(&m.home, "x").unwrap();

    // A third machine asks to join and this one approves; a login is sealed to it.
    let device = create_device_key().unwrap();
    let joiner = Me {
        machine: "11111111-2222-4333-8444-555555555555".into(),
        label: "b-laptop".into(),
        public_key: device.public_key.clone(),
    };
    let request = request_join(&drive, &joiner, NOW + 10).unwrap();
    let pending = pending_requests(&drive, Some(&record.machine), NOW + 20, None).unwrap();
    assert_eq!(
        approve(&drive, &pending[0], &vault_key(), NOW + 30).unwrap(),
        Approval::Granted
    );
    let owner = Owner {
        account_uuid: "a-1".into(),
        organization_uuid: "o-1".into(),
        ..Owner::default()
    };
    let blob = login_blob(
        "rust-access-not-real",
        "rust-refresh-not-real",
        NOW + 3_600_000,
        &["user:profile".into()],
        Some("max"),
        None,
    );
    let route = Route {
        machine: &joiner.machine,
        public_key: &joiner.public_key,
        profile: "work",
        from: &record.machine,
        replace: false,
    };
    send_login(
        &drive,
        &seal_login(&blob, &owner, &route, NOW + 40).unwrap(),
        None,
    )
    .unwrap();

    // Files a later version of zclaude keeps beside the journals: Node must leave them be.
    drive.plant(
        "config-33333333.json",
        r#"{"v":1,"machine":"x","sealed":{}}"#,
    );
    drive.plant("blob-0123456789abcdef.json", r#"{"v":1,"sealed":{}}"#);

    // What was written, handed to Node.
    let out = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(out.path().join("drive")).unwrap();
    for file in drive.list().unwrap() {
        std::fs::write(
            out.path().join("drive").join(&file.name),
            drive.read(&file.id).unwrap(),
        )
        .unwrap();
    }
    std::fs::copy(state::state_path(&m.home), out.path().join("state.json")).unwrap();
    let hashes: serde_json::Map<String, serde_json::Value> = local
        .snapshot()
        .iter()
        .map(|(k, v)| (k.clone(), json!(hash_of(v))))
        .collect();
    let stored: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(state::state_path(&m.home)).unwrap())
            .unwrap();
    let meta = json!({
        "vaultKey": encode_key(&vault_key()),
        "passphrase": self::meta()["passphrase"],
        "journals": { record.machine.clone(): hashes },
        "grant": { "machine": joiner.machine, "requestId": request.request_id, "device": { "publicKey": device.public_key, "privateKey": device.private_key } },
        "login": { "machine": joiner.machine, "profile": "work", "accessToken": "rust-access-not-real", "accountUuid": "a-1",
                   "device": { "publicKey": device.public_key, "privateKey": device.private_key } },
        "round": { "profiles": ["work"], "applied": ["work added", "router table updated", "new sessions start on work"] },
        "state": { "machine": record.machine, "label": record.label, "clock": stored["clock"], "applied": stored["applied"] },
    });
    std::fs::write(out.path().join("meta.json"), meta.to_string()).unwrap();

    let result = node_verify(out.path());
    assert!(
        result.status.success(),
        "Node refused what Rust wrote:\n{}\n{}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
}

/// A Rust machine with a synced configuration: a rule file, a skill, a memory index and settings
/// holding a credential that must never reach the vault.
fn machine_with_config() -> Machine {
    let m = rust_machine();
    let claude = paths::claude_dir(&m.env);
    std::fs::create_dir_all(claude.join("skills/writer")).unwrap();
    std::fs::write(claude.join("CLAUDE.md"), "# rules\n").unwrap();
    std::fs::write(
        claude.join("skills/writer/SKILL.md"),
        "---\nname: writer\n---\nSee ${HOME}/x and /Users/u/none.\n",
    )
    .unwrap();
    let memory = claude.join("projects/-srv-proj/memory/MEMORY.md");
    std::fs::create_dir_all(memory.parent().unwrap()).unwrap();
    std::fs::write(&memory, "> - [one](one.md): first\n").unwrap();
    std::fs::write(
        claude.join("settings.json"),
        r#"{"env":{"ANTHROPIC_API_KEY":"never-in-the-vault","FOO":"one"},"outputStyle":"default"}"#,
    )
    .unwrap();
    m
}

fn config_files_of(drive: &MemoryDrive) -> Vec<(String, String)> {
    drive
        .list()
        .unwrap()
        .into_iter()
        .filter(|f| f.name.starts_with("config-") || f.name.starts_with("blob-"))
        .map(|f| (f.name.clone(), drive.read(&f.id).unwrap()))
        .collect()
}

#[test]
fn node_rounds_beside_a_vault_of_config_files_and_leaves_them_byte_for_byte() {
    let m = machine_with_config();
    let drive = MemoryDrive::new();
    drive.plant("keyring.json", &golden_text("drive/keyring.json"));
    let clock = || NOW;
    let mut local = Local::new(&m.home, &m.env);
    local.daemon = Some(fake_daemon_with_profiles(m.home.root()).0);
    let outcome = sync_round(
        &drive,
        &Round {
            home: &m.home,
            env: &m.env,
            now: &clock,
            vault_key: Some(vault_key()),
        },
        &mut local,
    )
    .unwrap();
    assert!(
        outcome
            .applied
            .iter()
            .any(|l| l.starts_with("sent 5 configuration changes")),
        "{outcome:?}"
    );
    let mut before = config_files_of(&drive);
    assert_eq!(
        before
            .iter()
            .filter(|(n, _)| n.starts_with("config-"))
            .count(),
        1
    );
    assert_eq!(
        before
            .iter()
            .filter(|(n, _)| n.starts_with("blob-"))
            .count(),
        5,
        "one blob per distinct content: CLAUDE.md, SKILL.md, MEMORY.md and the two settings keys"
    );
    for (_, text) in &before {
        assert!(
            !text.contains("rules")
                && !text.contains("never-in-the-vault")
                && !text.contains("first"),
            "{text}"
        );
    }
    // Everything handed to Node, which runs a round of its own on a fresh machine and is
    // checked (by the script) to have changed none of these files.
    let out = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(out.path().join("drive")).unwrap();
    for file in drive.list().unwrap() {
        std::fs::write(
            out.path().join("drive").join(&file.name),
            drive.read(&file.id).unwrap(),
        )
        .unwrap();
    }
    let meta = json!({
        "vaultKey": encode_key(&vault_key()),
        "round": { "profiles": ["work"], "applied": ["work added"] },
    });
    std::fs::write(out.path().join("meta.json"), meta.to_string()).unwrap();
    let result = node_verify(out.path());
    assert!(
        result.status.success(),
        "Node refused the vault:\n{}\n{}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
    before.sort();
    let mut after: Vec<(String, String)> = std::fs::read_dir(out.path().join("drive"))
        .unwrap()
        .flatten()
        .map(|e| {
            (
                e.file_name().to_string_lossy().into_owned(),
                std::fs::read_to_string(e.path()).unwrap(),
            )
        })
        .filter(|(n, _)| n.starts_with("config-") || n.starts_with("blob-"))
        .collect();
    after.sort();
    assert_eq!(before, after);
}

#[test]
fn the_watcher_counts_only_the_synced_set() {
    let m = machine();
    let root = paths::claude_dir(&m.env);
    let yes = |relative: &str| {
        assert!(
            watch::interesting(&root, &root.join(relative)),
            "{relative}"
        )
    };
    let no = |relative: &str| {
        assert!(
            !watch::interesting(&root, &root.join(relative)),
            "{relative}"
        )
    };
    yes("settings.json");
    yes("CLAUDE.md");
    yes("skills/writer/SKILL.md");
    yes("skills");
    yes("projects");
    yes("projects/-srv-proj");
    yes("projects/-Users-u-work-not-scratch/memory/MEMORY.md");
    no("projects/-srv-proj/session.jsonl");
    no(
        "projects/-Users-u-Library-Application-Support-Claude-scratch-workspaces-w1/memory/MEMORY.md",
    );
    no("history.jsonl");
    no("file-history/1");
    no("skills/synced/x/SKILL.md");
    no("todos/1.json");
    no("settings.local.json");
}

#[test]
fn node_notices_when_what_rust_wrote_is_wrong() {
    // The check bites: a journal whose hash differs from the one claimed fails Node's verification.
    let m = rust_machine();
    let drive = MemoryDrive::new();
    drive.plant("keyring.json", &golden_text("drive/keyring.json"));
    let clock = || NOW;
    let mut local = Local::new(&m.home, &m.env);
    local.daemon = Some(fake_daemon_with_profiles(m.home.root()).0);
    sync_round(
        &drive,
        &Round {
            home: &m.home,
            env: &m.env,
            now: &clock,
            vault_key: Some(vault_key()),
        },
        &mut local,
    )
    .unwrap();
    let machine_id = state::read(&m.home, "x").unwrap().machine;
    let out = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(out.path().join("drive")).unwrap();
    for file in drive.list().unwrap() {
        std::fs::write(
            out.path().join("drive").join(&file.name),
            drive.read(&file.id).unwrap(),
        )
        .unwrap();
    }
    let wrong = json!({
        "vaultKey": encode_key(&vault_key()),
        "journals": { machine_id: { "router": "not-the-hash" } }
    });
    std::fs::write(out.path().join("meta.json"), wrong.to_string()).unwrap();
    let result = node_verify(out.path());
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("hash of router"));
}
