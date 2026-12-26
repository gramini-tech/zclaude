#[cfg(unix)]
use std::os::unix::fs::PermissionsExt as _;

use super::*;
use crate::sync::testkit::machine;

#[test]
fn the_file_store_keeps_an_object_of_strings_private_to_the_user() {
    let m = machine();
    let secrets = Secrets {
        home: &m.home,
        env: &m.env,
    };
    assert_eq!(secrets.read(Secret::Vault).unwrap(), None);
    secrets
        .write(Secret::Google, r#"{"refreshToken":"r","email":"e"}"#)
        .unwrap();
    secrets.write(Secret::Vault, "a2V5").unwrap();
    assert_eq!(
        secrets.read(Secret::Vault).unwrap().as_deref(),
        Some("a2V5")
    );
    let path = sync_dir(&m.home).join("secrets.json");
    let stored: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(
        stored,
        serde_json::json!({ "google": r#"{"refreshToken":"r","email":"e"}"#, "vault": "a2V5" })
    );
    #[cfg(unix)]
    assert_eq!(
        std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    secrets.write(Secret::Vault, "bmV3").unwrap();
    assert_eq!(
        secrets.read(Secret::Vault).unwrap().as_deref(),
        Some("bmV3")
    );
}

#[test]
fn removing_a_secret_leaves_the_others_and_a_missing_one_is_success() {
    let m = machine();
    let secrets = Secrets {
        home: &m.home,
        env: &m.env,
    };
    secrets.write(Secret::Google, "g").unwrap();
    secrets.write(Secret::Device, "d").unwrap();
    secrets.remove(Secret::Google).unwrap();
    secrets.remove(Secret::Vault).unwrap();
    assert_eq!(secrets.read(Secret::Google).unwrap(), None);
    assert_eq!(secrets.read(Secret::Device).unwrap().as_deref(), Some("d"));
}

#[test]
fn the_keychain_services_are_syncs_own() {
    for (secret, service) in [
        (Secret::Google, "cdeck-sync-google"),
        (Secret::Vault, "cdeck-sync-vault"),
        (Secret::Device, "cdeck-sync-device"),
    ] {
        assert_eq!(secret.service(), service);
        assert!(OwnItem::new(service).is_ok());
    }
}

/// Runs where it matters: in a session over SSH. At the desktop the store is open, and this
/// account's own secrets are in it, so it is left alone.
#[cfg(windows)]
#[test]
fn a_session_the_credential_manager_shuts_out_keeps_its_secrets_in_the_file() {
    let m = machine();
    let probe = OwnItem::new("cdeck-test-wincred").unwrap();
    if !matches!(
        keychain::read(&SystemKeychain, &probe, "lane-secrets"),
        Err(KeychainError::ShutOut(_))
    ) {
        return;
    }
    let env = Env::default();
    let secrets = Secrets {
        home: &m.home,
        env: &env,
    };
    // Not "none": a machine that joined at its desktop has one, where this session cannot look.
    assert!(matches!(
        secrets.read(Secret::Device),
        Err(SecretError::Keychain(KeychainError::ShutOut(_)))
    ));
    assert!(secrets.remove(Secret::Device).is_err());
    secrets.write(Secret::Device, "d").unwrap();
    assert_eq!(secrets.read(Secret::Device).unwrap().as_deref(), Some("d"));
    secrets.remove(Secret::Device).unwrap();
    assert!(secrets.read(Secret::Device).is_err());
}
