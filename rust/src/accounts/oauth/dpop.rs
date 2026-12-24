//! DPoP (RFC 9449): the proof Google's token endpoint wants with every ChatGPT-style
//! refresh, signed ES256 with a P-256 key kept beside the login (Google's own guide,
//! developers.google.com/identity/protocols/oauth2/native-app, read 24 Dec 2026).
//!
//! No crate in `Cargo.lock` that this crate can name exposes a P-256 signer: `p256`,
//! `ecdsa` and every JOSE crate are absent, and `ring` and `aws-lc-rs` are there only as
//! rustls's own dependencies (24 Dec 2026). So every function here answers
//! [`ProofFault::NoSigner`] until `ring` is a direct dependency. [`signing_input`] is
//! complete without it: what is left is its SHA-256 with ECDSA over the key's `d`.

use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::json;

use super::pkce;

/// A private P-256 device key as a JWK, stored with the login it signs for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Key {
    /// Always `EC`.
    pub kty: String,
    /// Always `P-256`.
    pub crv: String,
    pub x: String,
    pub y: String,
    /// The private scalar.
    pub d: String,
}

/// Why no proof could be made.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProofFault {
    #[error(
        "This build cannot sign Google's DPoP proof (ES256 over P-256): no crate cdeck depends on exposes that signer. Until `ring` is a dependency, sign in to the Google AI Ultra plan through `agy acp`."
    )]
    NoSigner,
    #[error("The login's DPoP key is not a P-256 key.")]
    NotP256,
}

/// The lifetime a proof's `iat` may differ from Google's clock by.
pub const CLOCK_LEEWAY: Duration = Duration::from_secs(10);

/// Whether a proof can be signed in this build.
#[must_use]
pub const fn available() -> bool {
    false
}

/// A new device key. [`ProofFault::NoSigner`] where none can be made.
pub fn generate_key() -> Result<Key, ProofFault> {
    Err(ProofFault::NoSigner)
}

/// A proof for a `POST` to `url`: `header.payload.signature`, each part base64url.
/// `jti` is unique per request (the code's SHA-256 for a code exchange); `iat` is Unix
/// seconds; `nonce` is the last `DPoP-Nonce` Google sent.
pub fn proof(
    key: &Key,
    url: &str,
    jti: &str,
    iat: i64,
    nonce: Option<&str>,
) -> Result<String, ProofFault> {
    let unsigned = signing_input(key, url, jti, iat, nonce)?;
    let signature = sign(key, unsigned.as_bytes())?;
    Ok(format!("{unsigned}.{}", pkce::base64url(&signature)))
}

/// Everything but the signature, ready to sign: the header with the public key and the
/// claims (`jti`, `htm`, `htu` without query or fragment, `iat`, `nonce`).
pub fn signing_input(
    key: &Key,
    url: &str,
    jti: &str,
    iat: i64,
    nonce: Option<&str>,
) -> Result<String, ProofFault> {
    if key.kty != "EC" || key.crv != "P-256" {
        return Err(ProofFault::NotP256);
    }
    let htu = url::Url::parse(url).map_or_else(
        |_| url.to_owned(),
        |at| format!("{}://{}{}", at.scheme(), at.authority(), at.path()),
    );
    let header = json!({
        "typ": "dpop+jwt",
        "alg": "ES256",
        "jwk": { "kty": key.kty, "crv": key.crv, "x": key.x, "y": key.y },
    });
    let mut claims = json!({ "jti": jti, "htm": "POST", "htu": htu, "iat": iat });
    if let Some(nonce) = nonce.filter(|n| !n.is_empty())
        && let Some(object) = claims.as_object_mut()
    {
        object.insert("nonce".to_owned(), json!(nonce));
    }
    Ok(format!(
        "{}.{}",
        pkce::base64url(header.to_string().as_bytes()),
        pkce::base64url(claims.to_string().as_bytes())
    ))
}

/// The signature step: the one place a signer is missing.
fn sign(_key: &Key, _input: &[u8]) -> Result<Vec<u8>, ProofFault> {
    Err(ProofFault::NoSigner)
}

#[cfg(test)]
mod tests {
    use base64::Engine as _;

    use super::*;

    fn key() -> Key {
        Key {
            kty: "EC".to_owned(),
            crv: "P-256".to_owned(),
            x: "x-coord".to_owned(),
            y: "y-coord".to_owned(),
            d: "d-scalar".to_owned(),
        }
    }

    #[test]
    fn the_unsigned_proof_is_google_s_shape_and_the_signature_is_a_clear_fault() {
        let url = "https://oauth2.googleapis.com/token?ignored=yes";
        let input = signing_input(&key(), url, "jti-1", 1_700_000_000, Some("nonce-1")).unwrap();
        let (header, claims) = input.split_once('.').unwrap();
        let decode = |part: &str| {
            let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
                .decode(part)
                .unwrap();
            serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()
        };
        assert_eq!(
            decode(header),
            json!({
                "typ": "dpop+jwt", "alg": "ES256",
                "jwk": { "kty": "EC", "crv": "P-256", "x": "x-coord", "y": "y-coord" }
            }),
            "only the public members: never d"
        );
        assert_eq!(
            decode(claims),
            json!({
                "jti": "jti-1", "htm": "POST", "htu": "https://oauth2.googleapis.com/token",
                "iat": 1_700_000_000_i64, "nonce": "nonce-1"
            })
        );
        assert_eq!(
            decode(
                signing_input(&key(), url, "jti-1", 1, None)
                    .unwrap()
                    .split_once('.')
                    .unwrap()
                    .1
            )
            .get("nonce"),
            None,
            "no nonce claim until Google sends one"
        );
        assert_eq!(
            proof(&key(), url, "jti-1", 1, None),
            Err(ProofFault::NoSigner)
        );
        assert!(!available());
        assert_eq!(generate_key(), Err(ProofFault::NoSigner));
        let other = Key {
            crv: "P-384".to_owned(),
            ..key()
        };
        assert_eq!(
            signing_input(&other, url, "j", 1, None),
            Err(ProofFault::NotP256)
        );
        let said = ProofFault::NoSigner.to_string();
        assert!(
            said.contains("`ring`") && said.contains("`agy acp`"),
            "{said}"
        );
    }

    #[test]
    fn the_stored_key_round_trips() {
        let text = serde_json::to_string(&key()).unwrap();
        let back: Key = serde_json::from_str(&text).unwrap();
        assert_eq!(back, key());
    }
}
