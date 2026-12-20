use serde_json::json;

use super::*;
use crate::sync::testkit::{golden_json, vault_key};

fn vectors() -> Value {
    golden_json("vectors.json")
}

fn hex_of(bytes: &[u8]) -> String {
    crate::model::paths::hex(bytes)
}

#[test]
fn scrypt_derives_what_node_derives_from_an_nfkc_normalised_passphrase() {
    let v = &vectors()["scrypt"];
    let salt = STANDARD.decode(v["salt"].as_str().unwrap()).unwrap();
    let kdf = Kdf {
        n: v["N"].as_u64().unwrap(),
        r: 8,
        p: 1,
    };
    let key = derive_key(v["passphrase"].as_str().unwrap(), &salt, kdf).unwrap();
    assert_eq!(hex_of(&key), v["keyHex"].as_str().unwrap());
    // The ligature and the plain letters are one passphrase.
    assert_eq!(derive_key("pässwörd final 12345", &salt, kdf).unwrap(), key);
}

#[test]
fn opens_a_message_node_sealed() {
    let v = &vectors()["seal"];
    let key: Vec<u8> = (0..32)
        .map(|i| u8::from_str_radix(&v["keyHex"].as_str().unwrap()[2 * i..2 * i + 2], 16).unwrap())
        .collect();
    let sealed = Sealed::from_value(Some(&v["sealed"]));
    let plain = open(&key, &sealed, v["aad"].as_str().unwrap()).unwrap();
    assert_eq!(
        String::from_utf8(plain).unwrap(),
        v["plaintext"].as_str().unwrap()
    );
    // Bound to its name: another name does not open it.
    assert!(matches!(
        open(&key, &sealed, "journal-y.json"),
        Err(CryptoError::BadCiphertext(_))
    ));
}

#[test]
fn what_rust_seals_has_nodes_shape_and_round_trips() {
    let key = [9_u8; 32];
    let sealed = seal(&key, b"hello", "a.json").unwrap();
    assert_eq!(STANDARD.decode(&sealed.iv).unwrap().len(), 12);
    assert_eq!(STANDARD.decode(&sealed.tag).unwrap().len(), 16);
    assert_eq!(STANDARD.decode(&sealed.ct).unwrap().len(), 5);
    assert_eq!(open(&key, &sealed, "a.json").unwrap(), b"hello");
    assert_eq!(
        sealed
            .to_value()
            .as_object()
            .unwrap()
            .keys()
            .collect::<Vec<_>>(),
        ["iv", "ct", "tag"]
    );
    let mut torn = sealed.clone();
    torn.ct = STANDARD.encode(b"hellp");
    assert!(open(&key, &torn, "a.json").is_err());
    assert!(open(&[1_u8; 32], &sealed, "a.json").is_err());
    assert!(open(&key, &Sealed::from_value(None), "a.json").is_err());
}

#[test]
fn opens_the_keyring_node_made_and_tells_a_wrong_passphrase() {
    let keyring = golden_json("drive/keyring.json");
    let key = unlock_keyring(&keyring, "correct horse battery staple").unwrap();
    assert_eq!(key, vault_key());
    assert!(keyring_opens(&keyring, &key));
    assert!(!keyring_opens(&keyring, &[0_u8; 32]));
    assert_eq!(
        unlock_keyring(&keyring, "wrong wrong wrong"),
        Err(CryptoError::BadPassphrase)
    );
}

#[test]
fn a_keyring_in_another_format_is_refused_with_the_way_out() {
    let mut keyring = golden_json("drive/keyring.json");
    keyring["kdf"]["name"] = json!("argon2");
    let error = unlock_keyring(&keyring, "correct horse battery staple").unwrap_err();
    assert!(error.to_string().contains("sync off --erase"), "{error}");
    keyring["kdf"]["name"] = json!("scrypt");
    keyring["v"] = json!(2);
    assert!(unlock_keyring(&keyring, "x").is_err());
}

#[test]
fn a_new_keyring_has_nodes_fields_and_opens_with_its_passphrase() {
    let (keyring, key) =
        create_keyring("a long enough passphrase", "2026-12-20T09:00:00.000Z").unwrap();
    assert_eq!(
        keyring.as_object().unwrap().keys().collect::<Vec<_>>(),
        ["v", "kdf", "wrap", "check", "createdAt"]
    );
    assert_eq!(keyring["kdf"]["N"], 131_072);
    assert_eq!(
        unlock_keyring(&keyring, "a long enough passphrase").unwrap(),
        key
    );
    assert_eq!(
        create_keyring("short", "x").unwrap_err(),
        CryptoError::TooShort
    );
    // Twelve UTF-16 units, not twelve scalars: an emoji counts as two.
    assert!(create_keyring(&"\u{1F600}".repeat(6), "x").is_ok());
    assert!(create_keyring(&"\u{1F600}".repeat(5), "x").is_err());
}

#[test]
fn opens_a_grant_node_sealed_to_a_device() {
    let v = &vectors()["grant"];
    let device = DeviceKey {
        public_key: v["device"]["publicKey"].as_str().unwrap().to_owned(),
        private_key: v["device"]["privateKey"].as_str().unwrap().to_owned(),
    };
    let grant = Grant::from_value(&v["grant"]);
    let key = open_from_device(&grant, &device, v["aad"].as_str().unwrap()).unwrap();
    assert_eq!(hex_of(&key), v["vaultKeyHex"].as_str().unwrap());
    assert!(open_from_device(&grant, &device, "grant-other.json").is_err());
    let stranger = create_device_key().unwrap();
    assert!(open_from_device(&grant, &stranger, v["aad"].as_str().unwrap()).is_err());
}

#[test]
fn a_grant_rust_seals_round_trips_and_carries_node_shaped_pem() {
    let device = create_device_key().unwrap();
    assert!(
        device
            .public_key
            .starts_with("-----BEGIN PUBLIC KEY-----\n")
    );
    assert!(device.public_key.ends_with("-----END PUBLIC KEY-----\n"));
    assert!(
        device
            .private_key
            .starts_with("-----BEGIN PRIVATE KEY-----\n")
    );
    assert_eq!(device.public_key.lines().nth(1).unwrap().len(), 60);
    assert_eq!(device.private_key.lines().nth(1).unwrap().len(), 64);
    let grant = seal_to_device(&[5_u8; 32], &device.public_key, "grant-m.json").unwrap();
    assert!(grant.ephemeral.starts_with("-----BEGIN PUBLIC KEY-----\n"));
    assert_eq!(
        open_from_device(&grant, &device, "grant-m.json").unwrap(),
        [5_u8; 32]
    );
}

#[test]
fn the_join_code_is_twenty_bits_of_the_pems_sha256() {
    let v = &vectors()["deviceCode"];
    assert_eq!(
        device_code(v["publicKey"].as_str().unwrap()),
        v["code"].as_str().unwrap()
    );
    assert_eq!(show_code("004217"), "004 217");
    assert_eq!(device_code("anything").len(), 6);
}

#[test]
fn uuids_are_version_four() {
    let id = random_uuid().unwrap();
    assert_eq!(id.len(), 36);
    assert_eq!(id.as_bytes()[14], b'4');
    assert!(matches!(id.as_bytes()[19], b'8' | b'9' | b'a' | b'b'));
    assert_ne!(id, random_uuid().unwrap());
}

#[test]
fn a_stored_vault_key_must_be_32_bytes() {
    assert_eq!(decode_key(&encode_key(&[3_u8; 32])).unwrap(), [3_u8; 32]);
    assert!(decode_key("").is_err());
    assert!(decode_key(&encode_key(&[3_u8; 31])).is_err());
}
