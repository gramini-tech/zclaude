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
        (Secret::Google, "zclaude-sync-google"),
        (Secret::Vault, "zclaude-sync-vault"),
        (Secret::Device, "zclaude-sync-device"),
    ] {
        assert_eq!(secret.service(), service);
        assert!(OwnItem::new(service).is_ok());
    }
}
