//! Each machine renews only the lineage it holds itself (owner, 21 Dec 2026: "each machine can
//! have its own refresh token created from that and it renews based on that refresh token").
//!
//! The property, as tests hold it: an Anthropic OAuth credential leaves a machine through sync
//! in one shape only, a login minted here for one other machine and sealed to that machine's
//! device key; nothing else a round writes (journals, the `secret/` keys, the configuration
//! manifest and its blobs) carries one. So two machines never hold one lineage, and a renewal on
//! each spends its own refresh token. Everything runs on `MemoryDrive`, scratch homes and a fake
//! token endpoint; no real login, Keychain or service is touched.

use std::path::Path;

use serde_json::{Value, json};

use crate::model::testkit::{Answer, Requests, http_server};
use crate::service::keychain::SystemKeychain;
use crate::service::lineage::Machine as Renewer;
use crate::service::renew::{self, Options, Step};
use crate::sync::config::{self, manifest};
use crate::sync::crypto::{Key, decode_key, encode_key};
use crate::sync::devices::device_key;
use crate::sync::drive::Drive;
use crate::sync::drive::memory::MemoryDrive;
use crate::sync::engine::{Round, sync_round};
use crate::sync::journal::open_journal;
use crate::sync::local::Local;
use crate::sync::remote_login::{Owner, Route, login_blob, login_name, seal_login, send_login};
use crate::sync::secrets::{Secret, Secrets};
use crate::sync::state;
use crate::sync::testkit::{Machine, fake_daemon_with_profiles, golden_text, machine, vault_key};

const NOW: i64 = 1_797_757_200_000;
const HOUR: i64 = 3_600_000;

#[allow(clippy::cast_precision_loss)] // a test's wall clock in milliseconds is exact in f64
fn ms(at: i64) -> f64 {
    at as f64
}

/// A token endpoint that rotates whatever refresh token it is given and records the request.
fn token_endpoint() -> (String, Requests) {
    http_server(move |seen| {
        let body: Value = serde_json::from_str(&seen.body).unwrap_or(Value::Null);
        Answer::ok(&json!({
            "access_token": format!("next-access-{}", body["refresh_token"].as_str().unwrap_or("")),
            "refresh_token": format!("next-{}", body["refresh_token"].as_str().unwrap_or("")),
            "expires_in": 3600,
        }))
    })
}

fn refresh_tokens(seen: &Requests) -> Vec<String> {
    seen.lock()
        .unwrap()
        .iter()
        .map(|seen| {
            let body: Value = serde_json::from_str(&seen.body).unwrap_or(Value::Null);
            body["refresh_token"].as_str().unwrap_or("").to_owned()
        })
        .collect()
}

fn owner() -> Owner {
    Owner {
        account_uuid: "a-1".into(),
        organization_uuid: "o-1".into(),
        email: Some("me@example.com".into()),
        organization: Some("Example Inc".into()),
    }
}

fn profile_dir(m: &Machine, name: &str) -> std::path::PathBuf {
    m.home.root().join("profiles").join(name).join("home")
}

/// A profile registered by core's own writer: `account` is bound, so a mint for it can be checked.
fn add_profile(m: &Machine, name: &str, bound: bool) {
    let dir = profile_dir(m, name);
    std::fs::create_dir_all(&dir).unwrap();
    let account = if bound {
        json!({ "accountUuid": "a-1", "organizationUuid": "o-1", "email": "me@example.com", "organization": "Example Inc" })
    } else {
        Value::Null
    };
    let file = m.home.registry();
    let mut registry: Value = std::fs::read_to_string(&file)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_else(|| json!({ "version": 1, "profiles": {} }));
    registry["profiles"][name] = json!({
        "name": name, "provider": "anthropic", "dir": dir.display().to_string(),
        "share": { "config": true, "history": true }, "createdAt": "2026-12-20T09:00:00.000Z",
        "account": account,
    });
    std::fs::write(file, registry.to_string()).unwrap();
}

/// A Claude login as Claude Code stores it on a machine without a Keychain.
fn store_login(m: &Machine, name: &str, access: &str, refresh: &str) {
    let dir = profile_dir(m, name);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join(".credentials.json"),
        crate::service::testkit::login(access, refresh, u64::try_from(NOW + 60_000).unwrap()),
    )
    .unwrap();
}

fn held_login(m: &Machine, name: &str) -> Value {
    let path = profile_dir(m, name).join(".credentials.json");
    serde_json::from_str(&std::fs::read_to_string(&path).unwrap_or_default()).unwrap_or(Value::Null)
}

/// A machine in the vault: the vault key in its secret store, a device key, a machine id.
fn join_vault(m: &Machine) -> (String, String) {
    let secrets = Secrets {
        home: &m.home,
        env: &m.env,
    };
    secrets
        .write(Secret::Vault, &encode_key(&vault_key()))
        .unwrap();
    let device = device_key(&secrets).unwrap();
    let id = state::read(&m.home, "x").unwrap().machine;
    (id, device.public_key)
}

fn round(m: &Machine, drive: &MemoryDrive, at: i64) {
    let mut local = Local::new(&m.home, &m.env);
    local.daemon = Some(fake_daemon_with_profiles(m.home.root()).0);
    let clock = move || at;
    sync_round(
        drive,
        &Round {
            home: &m.home,
            env: &m.env,
            now: &clock,
            vault_key: Some(vault_key()),
        },
        &mut local,
    )
    .unwrap();
}

/// One renewal on `m`, against `url`, at `now`.
fn renew(m: &Machine, url: &str, now: f64) -> renew::Report {
    let keychain = SystemKeychain::new(&m.env);
    let ps = |_: &[&str]| Some(String::new());
    let renewer = Renewer {
        home: &m.home,
        env: &m.env,
        keychain: &keychain,
        ps: &ps,
        token_url: url,
        cwd: Path::new("/").to_path_buf(),
    };
    renew::run(
        &renewer,
        &Options {
            force: false,
            horizon_ms: renew::HORIZON_MS,
            now_ms: now,
            after_renew: &|_| {},
        },
    )
    .unwrap()
}

fn drive_with_keyring() -> MemoryDrive {
    let drive = MemoryDrive::new();
    drive.plant("keyring.json", &golden_text("drive/keyring.json"));
    drive
}

/// Three machines with the profile `work`, each holding a login of its own: A signed in, and
/// a login minted here for B and for C, sealed to each, as `zclaude sync login` leaves them.
fn three_machines() -> ([Machine; 3], MemoryDrive) {
    let machines = [machine(), machine(), machine()];
    let drive = drive_with_keyring();
    let [a, b, c] = &machines;
    let (a_id, _) = join_vault(a);
    let (b_id, b_key) = join_vault(b);
    let (c_id, c_key) = join_vault(c);
    add_profile(a, "work", true);
    store_login(a, "work", "access-a", "refresh-a");
    round(a, &drive, NOW);
    for (target, key, tag) in [(&b_id, &b_key, "b"), (&c_id, &c_key, "c")] {
        let minted = login_blob(
            &format!("access-{tag}"),
            &format!("refresh-{tag}"),
            NOW + 60_000,
            &["user:inference".to_owned(), "user:profile".to_owned()],
            Some("max"),
            Some("default_claude_max_5x"),
        );
        let sealed = seal_login(
            &minted,
            &owner(),
            &Route {
                machine: target,
                public_key: key,
                profile: "work",
                from: &a_id,
                replace: false,
            },
            NOW,
        )
        .unwrap();
        send_login(&drive, &sealed, None).unwrap();
    }
    round(b, &drive, NOW + 1_000);
    round(c, &drive, NOW + 2_000);
    round(a, &drive, NOW + 3_000);
    (machines, drive)
}

#[test]
fn three_machines_each_hold_their_own_lineage_and_each_renewal_spends_only_its_own() {
    let (machines, drive) = three_machines();
    let [a, b, c] = &machines;
    for (m, tag) in [(a, "a"), (b, "b"), (c, "c")] {
        assert_eq!(
            held_login(m, "work")["claudeAiOauth"]["refreshToken"],
            format!("refresh-{tag}"),
            "{} holds its own login after the rounds",
            m.user.display()
        );
    }
    // Nothing is waiting in the vault any more: each mint was taken by its target.
    assert!(
        !drive.names().iter().any(|n| n.starts_with("login-")),
        "{:?}",
        drive.names()
    );

    let (url, seen) = token_endpoint();
    let now = ms(NOW + 10_000);
    for m in &machines {
        let report = renew(m, &url, now);
        assert_eq!(
            report.entries[0].step,
            Step::Renewed {
                rotated: true,
                written: vec!["work".into()]
            },
            "{}",
            m.user.display()
        );
    }
    let spent = refresh_tokens(&seen);
    assert_eq!(spent.len(), 3, "one refresh per machine");
    let distinct: std::collections::BTreeSet<&str> = spent.iter().map(String::as_str).collect();
    assert_eq!(
        distinct.into_iter().collect::<Vec<_>>(),
        ["refresh-a", "refresh-b", "refresh-c"],
        "the refresh tokens the machines spent are disjoint"
    );
    // Each machine now holds the token its own refresh minted, and nobody else's.
    for (m, tag) in [(a, "a"), (b, "b"), (c, "c")] {
        assert_eq!(
            held_login(m, "work")["claudeAiOauth"]["refreshToken"],
            format!("next-refresh-{tag}")
        );
    }
    // Rounds after the renewals carry no credential either.
    for (i, m) in machines.iter().enumerate() {
        round(m, &drive, NOW + 20_000 + i64::try_from(i).unwrap());
    }
    assert_no_credential_in_the_vault(
        &drive,
        &[
            "access-a",
            "refresh-a",
            "access-b",
            "refresh-b",
            "access-c",
            "refresh-c",
            "next-refresh-a",
            "next-refresh-b",
            "next-refresh-c",
            "claudeAiOauth",
        ],
    );
}

#[test]
fn an_installed_mint_is_the_targets_own_lineage_however_its_minter_renews() {
    let (machines, drive) = three_machines();
    let [a, b, _] = &machines;
    let (url, seen) = token_endpoint();
    let now = ms(NOW + 10_000);
    // The minting machine renews twice: B's login is not its lineage and never changes.
    for _ in 0..2 {
        renew(a, &url, now);
        round(a, &drive, NOW + 30_000);
        round(b, &drive, NOW + 31_000);
        assert_eq!(
            held_login(b, "work")["claudeAiOauth"]["refreshToken"],
            "refresh-b",
            "a round after A's renewal leaves B's login as it was"
        );
    }
    assert_eq!(refresh_tokens(&seen), ["refresh-a", "next-refresh-a"]);
    let a_now = held_login(a, "work")["claudeAiOauth"]["refreshToken"]
        .as_str()
        .unwrap()
        .to_owned();
    renew(b, &url, now);
    assert_eq!(
        held_login(a, "work")["claudeAiOauth"]["refreshToken"],
        a_now,
        "B's renewal does not touch A's"
    );
}

/// Every file in the vault as its plaintext, opened under the vault key where it is sealed;
/// a file sealed to a device (a login for a machine) stays as it is and is named.
fn plaintexts(drive: &MemoryDrive) -> Vec<(String, String)> {
    let key: Key = decode_key(&encode_key(&vault_key())).unwrap();
    drive
        .list()
        .unwrap()
        .into_iter()
        .map(|file| {
            let text = drive.read(&file.id).unwrap();
            let plain = if file.name.starts_with("journal-") {
                open_journal(&text, &key)
                    .map(|j| j.to_value().to_string())
                    .unwrap_or(text.clone())
            } else if file.name.starts_with(manifest::MANIFEST_PREFIX) {
                manifest::open_manifest(
                    &text,
                    manifest::manifest_machine(&file.name).unwrap_or(""),
                    &key,
                )
                .map(|m| m.to_value().to_string())
                .unwrap_or(text.clone())
            } else if file.name.starts_with(manifest::BLOB_PREFIX) {
                let sha = file
                    .name
                    .trim_start_matches(manifest::BLOB_PREFIX)
                    .trim_end_matches(".json");
                manifest::open_blob(&text, sha, &key)
                    .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
                    .unwrap_or(text.clone())
            } else {
                text.clone()
            };
            (file.name.clone(), plain)
        })
        .collect()
}

/// The guard: no credential of any machine is in the vault in the clear, under the vault key or
/// as a `secret/` key; the only files holding a login are sealed to one device.
fn assert_no_credential_in_the_vault(drive: &MemoryDrive, secrets: &[&str]) {
    for (name, plain) in plaintexts(drive) {
        if name.starts_with("login-") {
            let text = drive.text(&name).unwrap();
            assert!(
                secrets.iter().all(|s| !text.contains(s)),
                "{name} carries a login in the clear: {text}"
            );
            continue;
        }
        for secret in secrets {
            assert!(
                !plain.contains(secret),
                "{name} carries \"{secret}\" through the vault: {plain}"
            );
        }
        assert!(
            !plain.contains("\"secret/work\""),
            "{name} carries an Anthropic credential as a synced key: {plain}"
        );
    }
}

#[test]
fn no_oauth_credential_leaves_a_machine_through_sync_except_as_a_sealed_mint() {
    let m = machine();
    let drive = drive_with_keyring();
    let (my_id, _) = join_vault(&m);
    add_profile(&m, "work", true);
    // The profile's login: the plaintext file Claude Code keeps where there is no Keychain, and
    // the identity block beside it.
    store_login(&m, "work", "access-profile", "refresh-profile");
    std::fs::write(
        profile_dir(&m, "work").join(".claude.json"),
        json!({ "oauthAccount": { "accountUuid": "a-1", "organizationUuid": "o-1", "emailAddress": "me@example.com" } }).to_string(),
    )
    .unwrap();
    // The default login, in the directory the configuration round reads: its file, and a token
    // in the environment settings.
    let claude = config::paths::claude_dir(&m.env);
    std::fs::create_dir_all(&claude).unwrap();
    std::fs::write(
        claude.join(".credentials.json"),
        crate::service::testkit::login(
            "access-default",
            "refresh-default",
            u64::try_from(NOW + HOUR).unwrap(),
        ),
    )
    .unwrap();
    std::fs::write(
        claude.join(".claude.json"),
        json!({ "oauthAccount": { "accountUuid": "a-2", "emailAddress": "default@example.com" } })
            .to_string(),
    )
    .unwrap();
    std::fs::write(
        claude.join("settings.json"),
        r#"{"env":{"CLAUDE_CODE_OAUTH_TOKEN":"oauth-token-default","ANTHROPIC_API_KEY":"api-key-default","FOO":"one"},"outputStyle":"default"}"#,
    )
    .unwrap();
    std::fs::write(claude.join("CLAUDE.md"), "# rules\n").unwrap();
    // A Z.ai profile's key does travel: it is a static API key, not a rotating login.
    let zai = m.home.root().join("profiles/zai");
    std::fs::create_dir_all(zai.join("home")).unwrap();
    std::fs::write(
        zai.join("zai-credentials.json"),
        r#"{"apiKey":"zai-static-key"}"#,
    )
    .unwrap();
    let file = m.home.registry();
    let mut registry: Value =
        serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    registry["profiles"]["zai"] = json!({
        "name": "zai", "provider": "zai", "dir": zai.join("home").display().to_string(),
        "share": { "config": true, "history": true }, "createdAt": "2026-12-20T09:00:00.000Z", "account": null,
    });
    std::fs::write(file, registry.to_string()).unwrap();

    round(&m, &drive, NOW);
    // A mint for another machine, as `sync login` writes it.
    let theirs = machine();
    let (their_id, their_key) = join_vault(&theirs);
    let sealed = seal_login(
        &login_blob(
            "access-mint",
            "refresh-mint",
            NOW + 8 * HOUR,
            &["user:inference".to_owned()],
            Some("max"),
            None,
        ),
        &owner(),
        &Route {
            machine: &their_id,
            public_key: &their_key,
            profile: "work",
            from: &my_id,
            replace: false,
        },
        NOW,
    )
    .unwrap();
    send_login(&drive, &sealed, None).unwrap();
    round(&m, &drive, NOW + 1_000);

    let secrets = [
        "access-profile",
        "refresh-profile",
        "access-default",
        "refresh-default",
        "oauth-token-default",
        "api-key-default",
        "claudeAiOauth",
    ];
    assert_no_credential_in_the_vault(&drive, &secrets);
    // The mint is in the vault only as the target's sealed file.
    let mint = drive.text(&login_name(&their_id, "work")).unwrap();
    assert!(
        !mint.contains("refresh-mint") && !mint.contains("access-mint"),
        "{mint}"
    );
    // The Z.ai key travelled.
    let plain = plaintexts(&drive);
    assert!(
        plain.iter().any(|(_, p)| p.contains("zai-static-key")),
        "a Z.ai key is synced: {plain:?}"
    );
    // Nothing on this machine changed: its own logins are where they were.
    assert_eq!(
        held_login(&m, "work")["claudeAiOauth"]["refreshToken"],
        "refresh-profile"
    );
}

#[test]
fn the_synced_sets_exclude_every_credential_and_its_environment() {
    use crate::sync::config::paths::{AUTH_ENV, strip_auth, synced};
    for path in [
        ".credentials.json",
        ".claude.json",
        "profiles/work/home/.credentials.json",
        "history.jsonl",
    ] {
        assert!(!synced(path), "{path} is not synced");
    }
    assert!(synced("CLAUDE.md") && synced("settings.json#env") && synced("skills/writer/SKILL.md"));
    for key in [
        "ANTHROPIC_API_KEY",
        "ANTHROPIC_AUTH_TOKEN",
        "CLAUDE_CODE_OAUTH_TOKEN",
        "CLAUDE_CONFIG_DIR",
        "ZAI_API_KEY",
    ] {
        assert!(AUTH_ENV.contains(&key), "{key} is a credential key");
    }
    // The settings value that travels keeps the environment without its credential keys.
    let stripped =
        strip_auth(&json!({ "env": { "CLAUDE_CODE_OAUTH_TOKEN": "t", "FOO": "one" }, "x": 1 }));
    assert_eq!(stripped, json!({ "env": { "FOO": "one" }, "x": 1 }));

    // A snapshot never names an Anthropic profile's credential as a synced key.
    let m = machine();
    add_profile(&m, "work", true);
    store_login(&m, "work", "access-profile", "refresh-profile");
    let keys: Vec<String> = Local::new(&m.home, &m.env)
        .snapshot()
        .into_iter()
        .map(|(k, _)| k)
        .collect();
    assert_eq!(keys, ["profile/work"], "no secret/ key for a Claude login");
    // And a journal that carries one is refused: nothing is written.
    assert!(Local::new(&m.home, &m.env)
        .apply(
            "secret/work",
            &json!({ "kind": "claude", "claudeAiOauth": { "accessToken": "x", "refreshToken": "y" } })
        )
        .is_ok());
    assert_eq!(
        held_login(&m, "work")["claudeAiOauth"]["refreshToken"],
        "refresh-profile"
    );
}
