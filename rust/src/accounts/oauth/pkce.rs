//! PKCE (RFC 7636) and the random values a sign-in needs: a verifier with its S256
//! challenge, a state, a nonce. [`authorize_url`] builds an authorization page's address.

use base64::Engine as _;
use getrandom::fill;
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::Fault;

/// A login's verifier, which the token exchange proves, and the challenge sent before it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pkce {
    pub verifier: String,
    pub challenge: String,
}

/// Base64url without padding, as every OAuth value here is written.
#[must_use]
pub fn base64url(bytes: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

/// `bytes` random bytes as base64url. Nothing here can be predicted, so a failure to get
/// randomness stops the sign-in rather than continuing with a weak value.
pub fn random(count: usize) -> Result<String, Fault> {
    Ok(base64url(&bytes(count)?))
}

/// `n` random bytes.
pub fn bytes(n: usize) -> Result<Vec<u8>, Fault> {
    let mut out = vec![0u8; n];
    fill(&mut out)
        .map_err(|_| Fault::Later("No random values were available. Try again.".to_owned()))?;
    Ok(out)
}

/// A random RFC 4122-shaped id (`8-4-4-4-12` hex), as OpenAI's host id is written.
pub fn uuid() -> Result<String, Fault> {
    let mut raw = bytes(16)?;
    for (at, mask, set) in [(6usize, 0x0f, 0x40), (8, 0x3f, 0x80)] {
        if let Some(byte) = raw.get_mut(at) {
            *byte = (*byte & mask) | set;
        }
    }
    let hex = crate::model::paths::hex(&raw);
    Ok([
        hex.get(0..8),
        hex.get(8..12),
        hex.get(12..16),
        hex.get(16..20),
        hex.get(20..32),
    ]
    .into_iter()
    .map(Option::unwrap_or_default)
    .collect::<Vec<_>>()
    .join("-"))
}

/// The S256 challenge of a verifier: base64url without padding of its SHA-256.
#[must_use]
pub fn challenge(verifier: &str) -> String {
    base64url(&Sha256::digest(verifier.as_bytes()))
}

/// A fresh verifier and its challenge (32 random bytes, as RFC 7636 asks).
pub fn pkce() -> Result<Pkce, Fault> {
    let verifier = random(32)?;
    Ok(Pkce {
        challenge: challenge(&verifier),
        verifier,
    })
}

/// The authorization page's address: `endpoint` with `pairs` added to its query. An
/// endpoint that is not a URL is a setup fault, said as such.
pub fn authorize_url(endpoint: &str, pairs: &[(&str, &str)]) -> Result<String, Fault> {
    let mut url = url::Url::parse(endpoint).map_err(|_| {
        Fault::Needs(format!(
            "The authorization address is not a URL: {endpoint}"
        ))
    })?;
    url.query_pairs_mut().extend_pairs(pairs.iter().copied());
    Ok(url.to_string())
}

/// `a == b` without leaking where the two differ: the `state` check of a redirect.
#[must_use]
pub fn same(a: &str, b: &str) -> bool {
    crate::model::keychain::same_secret(a.as_bytes(), b.as_bytes())
}

/// A JWT's payload as JSON, read without checking its signature: the token came from the
/// company's own endpoint over TLS, and this crate has no JOSE verifier (see `dpop`).
#[must_use]
pub fn jwt_payload(token: &str) -> Option<Value> {
    let payload = token.split('.').nth(1)?;
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload.trim_end_matches('='))
        .ok()?;
    serde_json::from_slice(&bytes).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_challenge_is_the_rfc_7636_vector() {
        assert_eq!(
            challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
        let made = pkce().unwrap();
        assert_eq!(made.verifier.len(), 43, "32 bytes, base64url, no padding");
        assert_eq!(made.challenge, challenge(&made.verifier));
        assert_ne!(random(16).unwrap(), random(16).unwrap());
    }

    #[test]
    fn an_authorization_address_keeps_the_query_and_adds_ours() {
        let url = authorize_url(
            "https://auth.example.com/authorize?existing=1",
            &[
                ("client_id", "a b"),
                ("redirect_uri", "http://127.0.0.1:8080/callback"),
                ("scope", "api read:user"),
            ],
        )
        .unwrap();
        assert_eq!(
            url,
            "https://auth.example.com/authorize?existing=1&client_id=a+b&redirect_uri=http%3A%2F%2F127.0.0.1%3A8080%2Fcallback&scope=api+read%3Auser"
        );
        assert_eq!(
            authorize_url("not a url", &[]).unwrap_err(),
            Fault::Needs("The authorization address is not a URL: not a url".into())
        );
    }

    #[test]
    fn a_host_id_has_the_uuid_shape() {
        let id = uuid().unwrap();
        assert_eq!(id.len(), 36);
        let parts: Vec<usize> = id.split('-').map(str::len).collect();
        assert_eq!(parts, [8, 4, 4, 4, 12]);
        assert!(id.chars().all(|c| c.is_ascii_hexdigit() || c == '-'));
        assert!(
            id.split('-')
                .nth(3)
                .unwrap()
                .starts_with(['8', '9', 'a', 'b'])
        );
    }

    #[test]
    fn the_state_is_compared_whole() {
        assert!(same("abc", "abc"));
        assert!(!same("abc", "abd"));
        assert!(!same("abc", ""));
    }

    #[test]
    fn a_jwt_payload_is_read_and_a_token_without_one_is_none() {
        // header.payload.signature with the payload {"chatgpt_account_id":"acc-1"}.
        let token = format!(
            "{}.{}.sig",
            base64url(b"{\"alg\":\"RS256\"}"),
            base64url(b"{\"chatgpt_account_id\":\"acc-1\"}")
        );
        assert_eq!(jwt_payload(&token).unwrap()["chatgpt_account_id"], "acc-1");
        assert_eq!(jwt_payload("two-parts"), None);
        assert_eq!(jwt_payload("a.!!!.c"), None);
    }
}
