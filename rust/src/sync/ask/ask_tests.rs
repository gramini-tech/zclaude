use std::cell::RefCell;

use super::*;
use crate::sync::crypto::create_keyring;
use crate::sync::testkit::{golden_json, vault_key};

fn keyring() -> Value {
    golden_json("drive/keyring.json")
}

#[test]
fn the_right_passphrase_opens_the_vault_on_the_first_try() {
    let key = unlock_with(
        &keyring(),
        || Ok(Some("correct horse battery staple".into())),
        |_, _| panic!("no failure"),
    )
    .unwrap();
    assert_eq!(key, Some(vault_key()));
}

#[test]
fn a_wrong_passphrase_is_said_with_the_tries_left_and_the_third_miss_ends_it() {
    let said = RefCell::new(Vec::new());
    let result = unlock_with(
        &keyring(),
        || Ok(Some("wrong passphrase!".into())),
        |error, left| said.borrow_mut().push((error.to_string(), left)),
    );
    assert!(matches!(
        result,
        Err(SyncError::Crypto(CryptoError::BadPassphrase))
    ));
    let miss = "That passphrase does not open this vault.".to_owned();
    assert_eq!(*said.borrow(), [(miss.clone(), 2), (miss, 1)]);
}

#[test]
fn a_prompt_that_was_stopped_gives_no_key_and_no_error() {
    assert_eq!(
        unlock_with(&keyring(), || Ok(None), |_, _| panic!("none")).unwrap(),
        None
    );
}

#[test]
fn a_cancelled_prompt_is_a_cancel() {
    let error = unlock_with(&keyring(), || Err(SyncError::Cancelled), |_, _| {}).unwrap_err();
    assert!(matches!(error, SyncError::Cancelled));
}

#[test]
fn a_keyring_in_another_format_is_not_a_wrong_passphrase() {
    let (mut other, _) = create_keyring("a long enough passphrase", "x").unwrap();
    other["kdf"]["name"] = serde_json::json!("argon2");
    let error =
        unlock_with(&other, || Ok(Some("anything at all!!".into())), |_, _| {}).unwrap_err();
    assert!(error.to_string().contains("sync off --erase"), "{error}");
}

#[test]
fn a_passphrase_is_long_enough_at_twelve_utf16_units() {
    assert!(too_short("elevenchars"));
    assert!(!too_short("twelve chars"));
    assert!(too_short(&"\u{1F600}".repeat(5)));
    assert!(!too_short(&"\u{1F600}".repeat(6)));
}
