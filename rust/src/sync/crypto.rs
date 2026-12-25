//! The encryption behind sync (src/sync/crypto.js): AES-256-GCM messages bound to
//! a name, a scrypt-wrapped vault key, and X25519 sealing of the vault key to a
//! joining machine's device key. Everything a Node machine wrote opens here and
//! the reverse, so every parameter, base64 flavour and PEM byte is Node's.

use std::fmt::Write as _;

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use hkdf::Hkdf;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use unicode_normalization::UnicodeNormalization as _;
use x25519_dalek::{PublicKey, StaticSecret};

/// A passphrase shorter than this (in UTF-16 code units, as `String.length`) is refused.
pub const MIN_PASSPHRASE: usize = 12;
const KEYRING_AAD: &str = "zclaude-keyring-v1";
const KEYRING_CHECK_AAD: &str = "zclaude-keyring-check-v1";
const KEYRING_CHECK_TEXT: &str = "the key of this zclaude vault";
const GRANT_INFO: &[u8] = b"zclaude-grant-v1";
const KEY_BYTES: usize = 32;
const IV_BYTES: usize = 12;
const TAG_BYTES: usize = 16;
const SPKI_PREFIX: [u8; 12] = [
    0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x6e, 0x03, 0x21, 0x00,
];
const PKCS8_PREFIX: [u8; 16] = [
    0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x6e, 0x04, 0x22, 0x04, 0x20,
];

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum CryptoError {
    #[error("That passphrase does not open this vault.")]
    BadPassphrase,
    /// Altered, truncated, or written under another vault; the name is what was being opened.
    #[error("{0} could not be decrypted with this vault's key.")]
    BadCiphertext(String),
    #[error("{0}")]
    Format(String),
    #[error("A sync passphrase needs at least {MIN_PASSPHRASE} characters.")]
    TooShort,
    #[error("the system has no random numbers: {0}")]
    Random(String),
}

/// An AES-GCM message as stored: three standard base64 fields (with padding).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sealed {
    pub iv: String,
    pub ct: String,
    pub tag: String,
}

impl Sealed {
    #[must_use]
    pub fn to_value(&self) -> Value {
        json!({ "iv": self.iv, "ct": self.ct, "tag": self.tag })
    }

    /// Missing or malformed fields read as empty, so opening fails as `BadCiphertext`.
    #[must_use]
    pub fn from_value(value: Option<&Value>) -> Self {
        let field = |name: &str| {
            value
                .and_then(|v| v.get(name))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned()
        };
        Self {
            iv: field("iv"),
            ct: field("ct"),
            tag: field("tag"),
        }
    }
}

/// A 32-byte vault key. Zeroed on drop is not promised: it lives in the process only as long as a round.
pub type Key = [u8; KEY_BYTES];

pub fn random_bytes<const N: usize>() -> Result<[u8; N], CryptoError> {
    let mut bytes = [0_u8; N];
    getrandom::fill(&mut bytes).map_err(|e| CryptoError::Random(e.to_string()))?;
    Ok(bytes)
}

/// A random version 4 UUID in its lowercase text form (Node's `randomUUID`).
pub fn random_uuid() -> Result<String, CryptoError> {
    let mut b = random_bytes::<16>()?;
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let hex = crate::model::paths::hex(&b);
    Ok(format!(
        "{}-{}-{}-{}-{}",
        hex.get(0..8).unwrap_or_default(),
        hex.get(8..12).unwrap_or_default(),
        hex.get(12..16).unwrap_or_default(),
        hex.get(16..20).unwrap_or_default(),
        hex.get(20..).unwrap_or_default()
    ))
}

fn unb64(text: &str) -> Vec<u8> {
    STANDARD
        .decode(text.trim_end_matches('='))
        .unwrap_or_else(|_| {
            // Node's decoder is lenient; padding was stripped above, so retry as given.
            STANDARD.decode(text).unwrap_or_default()
        })
}

fn cipher(key: &[u8]) -> Result<Aes256Gcm, CryptoError> {
    Aes256Gcm::new_from_slice(key).map_err(|_| CryptoError::Format("a key is not 32 bytes".into()))
}

/// Encrypt `plaintext` under `key`, bound to `aad` (a file name).
pub fn seal(key: &[u8], plaintext: &[u8], aad: &str) -> Result<Sealed, CryptoError> {
    let iv = random_bytes::<IV_BYTES>()?;
    let mut out = cipher(key)?
        .encrypt(
            Nonce::from_slice(&iv),
            Payload {
                msg: plaintext,
                aad: aad.as_bytes(),
            },
        )
        .map_err(|_| CryptoError::Format("encryption failed".into()))?;
    let tag = out.split_off(out.len().saturating_sub(TAG_BYTES));
    Ok(Sealed {
        iv: STANDARD.encode(iv),
        ct: STANDARD.encode(out),
        tag: STANDARD.encode(tag),
    })
}

/// Decrypt what [`seal`] (or Node's `seal`) produced.
pub fn open(key: &[u8], sealed: &Sealed, aad: &str) -> Result<Vec<u8>, CryptoError> {
    let bad = || CryptoError::BadCiphertext(aad.to_owned());
    let iv = unb64(&sealed.iv);
    let tag = unb64(&sealed.tag);
    if iv.len() != IV_BYTES || tag.len() != TAG_BYTES {
        return Err(bad());
    }
    let mut joined = unb64(&sealed.ct);
    joined.extend_from_slice(&tag);
    cipher(key)?
        .decrypt(
            Nonce::from_slice(&iv),
            Payload {
                msg: &joined,
                aad: aad.as_bytes(),
            },
        )
        .map_err(|_| bad())
}

/// scrypt parameters as a keyring stores them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Kdf {
    pub n: u64,
    pub r: u32,
    pub p: u32,
}

/// The parameters of a new keyring: the OWASP figure, 128 MiB.
pub const KDF: Kdf = Kdf {
    n: 131_072,
    r: 8,
    p: 1,
};

/// The key a passphrase derives: NFKC-normalised UTF-8 through scrypt.
pub fn derive_key(passphrase: &str, salt: &[u8], kdf: Kdf) -> Result<Key, CryptoError> {
    if !kdf.n.is_power_of_two() || kdf.n < 2 {
        return Err(CryptoError::Format(
            "this vault's key derivation is not in the format this cdeck reads".into(),
        ));
    }
    let log_n = u8::try_from(kdf.n.trailing_zeros()).unwrap_or(u8::MAX);
    let params = scrypt::Params::new(log_n, kdf.r, kdf.p, KEY_BYTES)
        .map_err(|e| CryptoError::Format(format!("scrypt parameters refused: {e}")))?;
    let normalised: String = passphrase.nfkc().collect();
    let mut out = [0_u8; KEY_BYTES];
    scrypt::scrypt(normalised.as_bytes(), salt, &params, &mut out)
        .map_err(|e| CryptoError::Format(format!("scrypt failed: {e}")))?;
    Ok(out)
}

/// A new vault: a random vault key and the keyring (as the JSON stored in Drive) that wraps it.
pub fn create_keyring(passphrase: &str, created_at: &str) -> Result<(Value, Key), CryptoError> {
    if passphrase.encode_utf16().count() < MIN_PASSPHRASE {
        return Err(CryptoError::TooShort);
    }
    let vault_key = random_bytes::<KEY_BYTES>()?;
    let salt = random_bytes::<16>()?;
    let wrapping = derive_key(passphrase, &salt, KDF)?;
    let keyring = json!({
        "v": 1,
        "kdf": {
            "name": "scrypt",
            "N": KDF.n,
            "r": KDF.r,
            "p": KDF.p,
            "salt": STANDARD.encode(salt),
        },
        "wrap": seal(&wrapping, &vault_key, KEYRING_AAD)?.to_value(),
        "check": seal(&vault_key, KEYRING_CHECK_TEXT.as_bytes(), KEYRING_CHECK_AAD)?.to_value(),
        "createdAt": created_at,
    });
    Ok((keyring, vault_key))
}

/// Whether `vault_key` opens the vault this keyring wraps, without any passphrase.
#[must_use]
pub fn keyring_opens(keyring: &Value, vault_key: &[u8]) -> bool {
    let Some(check) = keyring.get("check") else {
        return false;
    };
    open(
        vault_key,
        &Sealed::from_value(Some(check)),
        KEYRING_CHECK_AAD,
    )
    .is_ok_and(|text| text == KEYRING_CHECK_TEXT.as_bytes())
}

/// The vault key a passphrase opens.
pub fn unlock_keyring(keyring: &Value, passphrase: &str) -> Result<Key, CryptoError> {
    let kdf = keyring.get("kdf");
    let format = || {
        CryptoError::Format(
            "This vault is not in the format this cdeck reads. Run `cdeck sync off --erase`, then `cdeck sync on`."
                .into(),
        )
    };
    if keyring.get("v").and_then(Value::as_u64) != Some(1)
        || kdf.and_then(|k| k.get("name")).and_then(Value::as_str) != Some("scrypt")
    {
        return Err(format());
    }
    let param = |name: &str| kdf.and_then(|k| k.get(name)).and_then(Value::as_u64);
    let salt = unb64(
        kdf.and_then(|k| k.get("salt"))
            .and_then(Value::as_str)
            .unwrap_or_default(),
    );
    let params = Kdf {
        n: param("N").ok_or_else(format)?,
        r: u32::try_from(param("r").ok_or_else(format)?).map_err(|_| format())?,
        p: u32::try_from(param("p").ok_or_else(format)?).map_err(|_| format())?,
    };
    let wrapping = derive_key(passphrase, &salt, params)?;
    let opened = open(
        &wrapping,
        &Sealed::from_value(keyring.get("wrap")),
        KEYRING_AAD,
    )
    .map_err(|_| CryptoError::BadPassphrase)?;
    Key::try_from(opened.as_slice()).map_err(|_| CryptoError::BadPassphrase)
}

#[must_use]
pub fn encode_key(key: &[u8]) -> String {
    STANDARD.encode(key)
}

/// A vault key from its stored text; exactly 32 bytes.
pub fn decode_key(text: &str) -> Result<Key, CryptoError> {
    Key::try_from(unb64(text).as_slice())
        .map_err(|_| CryptoError::Format("The stored vault key is not 32 bytes.".into()))
}

/// A device's key pair as PEM text (private: PKCS#8, public: SPKI), kept verbatim:
/// the text is hashed and used as key-derivation salt, so it is never re-encoded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceKey {
    pub public_key: String,
    pub private_key: String,
}

impl DeviceKey {
    /// 32 bytes for another use of this device's identity, named by `info`: they tell nothing of
    /// the key itself, and the same device always gets the same ones.
    pub fn derive(&self, info: &[u8]) -> Result<Key, CryptoError> {
        let private = unpem(&self.private_key, &PKCS8_PREFIX)
            .ok_or_else(|| CryptoError::Format("this device's key is not an X25519 key".into()))?;
        let mut out = [0_u8; KEY_BYTES];
        Hkdf::<Sha256>::new(None, &private)
            .expand(info, &mut out)
            .map_err(|_| CryptoError::Format("key derivation failed".into()))?;
        Ok(out)
    }
}

fn pem(label: &str, der: &[u8]) -> String {
    let body = STANDARD.encode(der);
    let mut out = format!("-----BEGIN {label}-----\n");
    let mut rest = body.as_str();
    while !rest.is_empty() {
        let (line, tail) = rest.split_at(rest.len().min(64));
        out.push_str(line);
        out.push('\n');
        rest = tail;
    }
    let _ = writeln!(out, "-----END {label}-----");
    out
}

fn unpem(text: &str, prefix: &[u8]) -> Option<[u8; 32]> {
    let body: String = text.lines().filter(|l| !l.starts_with("-----")).collect();
    let der = STANDARD.decode(body.trim()).ok()?;
    let raw = der.strip_prefix(prefix)?;
    <[u8; 32]>::try_from(raw).ok()
}

fn public_pem(public: &PublicKey) -> String {
    let mut der = SPKI_PREFIX.to_vec();
    der.extend_from_slice(public.as_bytes());
    pem("PUBLIC KEY", &der)
}

pub fn create_device_key() -> Result<DeviceKey, CryptoError> {
    let secret = StaticSecret::from(random_bytes::<32>()?);
    let mut der = PKCS8_PREFIX.to_vec();
    der.extend_from_slice(&secret.to_bytes());
    Ok(DeviceKey {
        public_key: public_pem(&PublicKey::from(&secret)),
        private_key: pem("PRIVATE KEY", &der),
    })
}

/// The six digits both screens show for a device's public key: 20 bits of its SHA-256.
#[must_use]
pub fn device_code(public_key_pem: &str) -> String {
    let d = Sha256::digest(public_key_pem.as_bytes());
    let byte = |i: usize| u32::from(d.get(i).copied().unwrap_or(0));
    let value = ((byte(0) << 12) | (byte(1) << 4) | (byte(2) >> 4)) % 1_000_000;
    format!("{value:06}")
}

/// A join code as shown: "211 532".
#[must_use]
pub fn show_code(code: &str) -> String {
    format!(
        "{} {}",
        code.get(..3).unwrap_or(code),
        code.get(3..).unwrap_or_default()
    )
}

fn grant_key(shared: &[u8], ephemeral_pem: &str, recipient_pem: &str) -> Result<Key, CryptoError> {
    let salt = format!("{ephemeral_pem}{recipient_pem}");
    let mut out = [0_u8; KEY_BYTES];
    Hkdf::<Sha256>::new(Some(salt.as_bytes()), shared)
        .expand(GRANT_INFO, &mut out)
        .map_err(|_| CryptoError::Format("key derivation failed".into()))?;
    Ok(out)
}

fn shared_secret(
    secret: &StaticSecret,
    public: &PublicKey,
    name: &str,
) -> Result<[u8; 32], CryptoError> {
    let shared = secret.diffie_hellman(public);
    if shared.as_bytes().iter().all(|b| *b == 0) {
        return Err(CryptoError::BadCiphertext(name.to_owned()));
    }
    Ok(*shared.as_bytes())
}

/// A grant: the vault key sealed to a device's public key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grant {
    pub ephemeral: String,
    pub sealed: Sealed,
}

pub fn seal_to_device(secret: &[u8], recipient_pem: &str, aad: &str) -> Result<Grant, CryptoError> {
    let recipient = unpem(recipient_pem, &SPKI_PREFIX)
        .ok_or_else(|| CryptoError::Format("a device's public key is not an X25519 key".into()))?;
    let ephemeral = StaticSecret::from(random_bytes::<32>()?);
    let ephemeral_pem = public_pem(&PublicKey::from(&ephemeral));
    let shared = shared_secret(&ephemeral, &PublicKey::from(recipient), aad)?;
    let key = grant_key(&shared, &ephemeral_pem, recipient_pem)?;
    Ok(Grant {
        sealed: seal(&key, secret, aad)?,
        ephemeral: ephemeral_pem,
    })
}

impl Grant {
    #[must_use]
    pub fn from_value(value: &Value) -> Self {
        Self {
            ephemeral: value
                .get("ephemeral")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            sealed: Sealed::from_value(value.get("sealed")),
        }
    }
}

/// Open a grant with this device's keys; the secret must be 32 bytes.
pub fn open_from_device(grant: &Grant, device: &DeviceKey, aad: &str) -> Result<Key, CryptoError> {
    let bad = || CryptoError::BadCiphertext(aad.to_owned());
    let private = unpem(&device.private_key, &PKCS8_PREFIX).ok_or_else(bad)?;
    let ephemeral = unpem(&grant.ephemeral, &SPKI_PREFIX).ok_or_else(bad)?;
    let shared = shared_secret(
        &StaticSecret::from(private),
        &PublicKey::from(ephemeral),
        aad,
    )?;
    let key = grant_key(&shared, &grant.ephemeral, &device.public_key)?;
    Key::try_from(open(&key, &grant.sealed, aad)?.as_slice()).map_err(|_| bad())
}

#[cfg(test)]
mod crypto_tests;
