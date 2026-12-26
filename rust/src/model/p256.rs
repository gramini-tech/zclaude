//! P-256 for what the web wants: ES256 signatures (RFC 7518, 3.4) and one key agreement. Both are
//! done by the library that TLS is done with; here is only how a key and a signature are written.

use std::sync::Arc;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rustls::SignatureScheme;
use rustls::crypto::aws_lc_rs;
use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::sign::SigningKey;
use serde_json::Value;

/// A P-256 private key in PKCS #8, up to its 32 bytes.
const PKCS8: [u8; 35] = [
    0x30, 0x41, 0x02, 0x01, 0x00, 0x30, 0x13, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01,
    0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07, 0x04, 0x27, 0x30, 0x25, 0x02, 0x01,
    0x01, 0x04, 0x20,
];
/// A public key as a point: `4`, then x and y.
pub const POINT: usize = 65;

/// A private key that signs, and its public half.
#[derive(Clone)]
pub struct Signer {
    key: Arc<dyn SigningKey>,
    pub public: Vec<u8>,
}

impl Signer {
    /// The key whose number is `scalar`; `None` for a number that is no key.
    #[must_use]
    pub fn of(scalar: &[u8]) -> Option<Self> {
        if scalar.len() != 32 {
            return None;
        }
        let der = [&PKCS8, scalar].concat();
        let der = PrivateKeyDer::from(PrivatePkcs8KeyDer::from(der));
        let key = aws_lc_rs::sign::any_ecdsa_type(&der).ok()?;
        let spki = key.public_key()?.to_vec();
        let public = spki.get(spki.len().checked_sub(POINT)?..)?.to_vec();
        Some(Self { key, public })
    }

    /// A new key, and the number to keep.
    #[must_use]
    pub fn new() -> Option<([u8; 32], Self)> {
        let mut scalar = [0u8; 32];
        getrandom::fill(&mut scalar).ok()?;
        Some((scalar, Self::of(&scalar)?))
    }

    /// `r` and `s`, 32 bytes each.
    fn sign(&self, input: &[u8]) -> Option<[u8; 64]> {
        let signer = self
            .key
            .choose_scheme(&[SignatureScheme::ECDSA_NISTP256_SHA256])?;
        plain(&signer.sign(input).ok()?)
    }

    /// A signed token: header, claims and signature.
    #[must_use]
    pub fn token(&self, header: &Value, claims: &Value) -> Option<String> {
        let part = |value: &Value| URL_SAFE_NO_PAD.encode(value.to_string());
        let unsigned = format!("{}.{}", part(header), part(claims));
        let signature = self.sign(unsigned.as_bytes())?;
        Some(format!("{unsigned}.{}", URL_SAFE_NO_PAD.encode(signature)))
    }
}

/// The two numbers of a signature that is written as DER.
fn plain(der: &[u8]) -> Option<[u8; 64]> {
    // SEQUENCE { INTEGER r, INTEGER s }; each fits in a byte of length.
    let mut rest = der.get(2..)?;
    let mut out = [0u8; 64];
    for half in out.as_chunks_mut::<32>().0 {
        let (&len, after) = rest.strip_prefix(&[0x02])?.split_first()?;
        let (number, after) = after.split_at_checked(usize::from(len))?;
        rest = after;
        // A leading zero says that the number is positive.
        let number = number.strip_prefix(&[0]).unwrap_or(number);
        half.get_mut(32usize.checked_sub(number.len())?..)?
            .copy_from_slice(number);
    }
    Some(out)
}

/// A new key's agreement with the holder of `theirs`: its public half and the shared secret.
#[must_use]
pub fn agree(theirs: &[u8]) -> Option<(Vec<u8>, Vec<u8>)> {
    let mine = aws_lc_rs::kx_group::SECP256R1.start().ok()?;
    let public = mine.pub_key().to_vec();
    let secret = mine.complete(theirs).ok()?;
    Some((public, secret.secret_bytes().to_vec()))
}

#[cfg(test)]
mod tests {
    use rustls::pki_types::alg_id;
    use serde_json::json;

    use super::*;

    fn bytes(text: &str) -> Vec<u8> {
        URL_SAFE_NO_PAD.decode(text).unwrap()
    }

    /// The key pair of RFC 7515, appendix A.3.
    #[test]
    fn a_key_has_the_public_half_that_the_standard_gives_it() {
        let signer = Signer::of(&bytes("jpsQnnGQmL-YBIffH1136cspYG6-0iY7X1fCE9-E9LI")).unwrap();
        let mut point = vec![4];
        point.extend(bytes("f83OJ3D2xF1Bg8vub9tLe1gHMzV76e8Tus9uPHvRVEU"));
        point.extend(bytes("x_FEzRu9m36HLN_tue659LNpXW6pCyStikYjKIWI5a0"));
        assert_eq!(signer.public, point);
        assert!(Signer::of(&[0; 32]).is_none(), "zero is no key");
        assert!(Signer::of(&[1; 31]).is_none());
    }

    #[test]
    fn a_token_s_signature_holds_for_its_key_and_its_words_alone() {
        let (_, signer) = Signer::new().unwrap();
        let check = |token: &str| {
            let (unsigned, signature) = token.rsplit_once('.').unwrap();
            let raw = bytes(signature);
            assert_eq!(raw.len(), 64);
            let [r, s] = [&raw[..32], &raw[32..]].map(|half| {
                let bare: Vec<u8> = half.iter().copied().skip_while(|b| *b == 0).collect();
                let sign: &[u8] = if bare[0] > 0x7f { &[0] } else { &[] };
                let mut out = vec![2, u8::try_from(sign.len() + bare.len()).unwrap()];
                out.extend(sign);
                out.extend(bare);
                out
            });
            let mut der = vec![0x30, u8::try_from(r.len() + s.len()).unwrap()];
            der.extend(r);
            der.extend(s);
            aws_lc_rs::default_provider()
                .signature_verification_algorithms
                .all
                .iter()
                .find(|a| {
                    a.public_key_alg_id() == alg_id::ECDSA_P256
                        && a.signature_alg_id() == alg_id::ECDSA_SHA256
                })
                .unwrap()
                .verify_signature(&signer.public, unsigned.as_bytes(), &der)
                .is_ok()
        };
        // Often enough that a number with a zero in front comes by.
        for n in 0..600 {
            let token = signer.token(&json!({"alg":"ES256"}), &json!({ "n": n }));
            assert!(check(&token.unwrap()));
        }
        let token = signer
            .token(&json!({"alg":"ES256"}), &json!({"n":1}))
            .unwrap();
        let other = token.replacen('.', "0.", 1);
        assert!(!check(&other));
    }

    #[test]
    fn two_sides_agree_on_one_secret_and_nonsense_is_refused() {
        let theirs = aws_lc_rs::kx_group::SECP256R1.start().unwrap();
        let (mine, secret) = agree(theirs.pub_key()).unwrap();
        assert_eq!(mine.len(), POINT);
        assert_eq!(theirs.complete(&mine).unwrap().secret_bytes(), secret);
        assert!(agree(&[4; POINT]).is_none(), "not a point of the curve");
    }
}

/// What holds for every input (`sh scripts/proofs.sh`).
#[cfg(kani)]
mod proofs {
    use super::plain;

    /// Any bytes at all are a signature or none; a number of 33 bytes and more is never cut to fit.
    #[kani::proof]
    #[kani::unwind(34)]
    fn any_der_is_two_numbers_or_none() {
        let der: [u8; 72] = kani::any();
        let len: usize = kani::any_where(|len| *len <= der.len());
        if plain(&der[..len]).is_some() {
            assert!(len >= 6 && der[2] == 2 && der[3] <= 33);
        }
    }
}
