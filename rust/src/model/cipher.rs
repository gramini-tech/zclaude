//! Encryption that is not TLS's own (the vault, a notice for a browser, a signed request, a key made
//! from another), done by the library that TLS brings: the program carries one of each cipher.

pub use aws_lc_rs::aead::{AES_128_GCM, AES_256_GCM, CHACHA20_POLY1305};
use aws_lc_rs::aead::{Aad, Algorithm, LessSafeKey, Nonce, UnboundKey};
use aws_lc_rs::agreement::{PrivateKey, UnparsedPublicKey, X25519, agree};
use aws_lc_rs::hkdf::{HKDF_SHA256, KeyType, Salt};
use aws_lc_rs::signature::{self, Ed25519KeyPair, KeyPair as _};

pub const NONCE: usize = 12;
/// An Ed25519 public key as DER, up to its 32 bytes.
const ED25519: [u8; 12] = [
    0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00,
];

/// `N` bytes that nobody can guess.
pub fn random<const N: usize>() -> Result<[u8; N], getrandom::Error> {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes)?;
    Ok(bytes)
}

fn key_of(algorithm: &'static Algorithm, key: &[u8]) -> Option<LessSafeKey> {
    Some(LessSafeKey::new(UnboundKey::new(algorithm, key).ok()?))
}

/// `plain` encrypted and its 16-byte tag, bound to `with`. `None` for a key of another length.
#[must_use]
pub fn seal(
    algorithm: &'static Algorithm,
    key: &[u8],
    nonce: [u8; NONCE],
    with: &[u8],
    plain: &[u8],
) -> Option<Vec<u8>> {
    let mut out = plain.to_vec();
    key_of(algorithm, key)?
        .seal_in_place_append_tag(
            Nonce::assume_unique_for_key(nonce),
            Aad::from(with),
            &mut out,
        )
        .ok()?;
    Some(out)
}

/// What [`seal`] made, opened. `None` when a byte of it, its key or its binding is another.
#[must_use]
pub fn open(
    algorithm: &'static Algorithm,
    key: &[u8],
    nonce: [u8; NONCE],
    with: &[u8],
    mut sealed: Vec<u8>,
) -> Option<Vec<u8>> {
    let plain = key_of(algorithm, key)?
        .open_in_place(
            Nonce::assume_unique_for_key(nonce),
            Aad::from(with),
            &mut sealed,
        )
        .ok()?
        .len();
    sealed.truncate(plain);
    Some(sealed)
}

struct Length(usize);

impl KeyType for Length {
    fn len(&self) -> usize {
        self.0
    }
}

/// `N` bytes made from `secret` for the use that `info` names (HKDF with SHA-256).
#[must_use]
pub fn derive<const N: usize>(salt: &[u8], secret: &[u8], info: &[&[u8]]) -> Option<[u8; N]> {
    let mut out = [0; N];
    Salt::new(HKDF_SHA256, salt)
        .extract(secret)
        .expand(info, Length(N))
        .ok()?
        .fill(&mut out)
        .ok()?;
    Some(out)
}

/// HMAC with SHA-256.
#[must_use]
pub fn mac(key: &[u8], text: &[u8]) -> Vec<u8> {
    use aws_lc_rs::hmac;
    let key = hmac::Key::new(hmac::HMAC_SHA256, key);
    hmac::sign(&key, text).as_ref().to_vec()
}

/// HMAC with SHA-1, which the six digits of an authenticator are made with.
#[must_use]
pub fn mac_1(key: &[u8], text: &[u8]) -> Vec<u8> {
    use aws_lc_rs::hmac;
    let key = hmac::Key::new(hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, key);
    hmac::sign(&key, text).as_ref().to_vec()
}

/// SHA-1, which a web socket is answered with. It keeps nothing secret.
#[must_use]
pub fn sha1(text: &[u8]) -> Vec<u8> {
    use aws_lc_rs::digest;
    digest::digest(&digest::SHA1_FOR_LEGACY_USE_ONLY, text)
        .as_ref()
        .to_vec()
}

/// HMAC with SHA-512.
#[must_use]
pub fn mac_512(key: &[u8], text: &[u8]) -> [u8; 64] {
    use aws_lc_rs::hmac;
    let key = hmac::Key::new(hmac::HMAC_SHA512, key);
    let made = hmac::sign(&key, text);
    made.as_ref().try_into().unwrap_or([0; 64])
}

/// Whether two texts are the same, in a time that tells nothing of where they differ.
#[must_use]
pub fn is_same(one: &[u8], other: &[u8]) -> bool {
    aws_lc_rs::constant_time::verify_slices_are_equal(one, other).is_ok()
}

/// The public half of an X25519 key.
#[must_use]
pub fn x25519_public(private: &[u8; 32]) -> Option<[u8; 32]> {
    let private = PrivateKey::from_private_key(&X25519, private).ok()?;
    private.compute_public_key().ok()?.as_ref().try_into().ok()
}

/// What two X25519 keys have in common. `None` for a public key that gives everybody the same:
/// the library refuses it.
#[must_use]
pub fn x25519_shared(private: &[u8; 32], public: &[u8; 32]) -> Option<[u8; 32]> {
    let private = PrivateKey::from_private_key(&X25519, private).ok()?;
    let public = UnparsedPublicKey::new(&X25519, public);
    agree(&private, public, (), |shared| {
        shared.try_into().map_err(|_| ())
    })
    .ok()
}

fn ed25519(seed: &[u8; 32]) -> Option<Ed25519KeyPair> {
    Ed25519KeyPair::from_seed_unchecked(seed).ok()
}

/// The public half of the Ed25519 key that `seed` makes, as DER.
#[must_use]
pub fn ed25519_public(seed: &[u8; 32]) -> Option<Vec<u8>> {
    let pair = ed25519(seed)?;
    Some([&ED25519, pair.public_key().as_ref()].concat())
}

/// `text`, signed with the Ed25519 key that `seed` makes.
/// The 32 bytes of such a key, out of its DER.
#[must_use]
pub fn ed25519_raw(der: &[u8]) -> Option<&[u8; 32]> {
    der.strip_prefix(&ED25519)?.try_into().ok()
}

#[must_use]
pub fn ed25519_sign(seed: &[u8; 32], text: &[u8]) -> Option<Vec<u8>> {
    Some(ed25519(seed)?.sign(text).as_ref().to_vec())
}

/// Whether the key whose public half is `public` (DER) signed `text`.
#[must_use]
pub fn ed25519_signed(public: &[u8], text: &[u8], signature: &[u8]) -> bool {
    let key = public.strip_prefix(&ED25519);
    key.is_some_and(|key| {
        let key = signature::UnparsedPublicKey::new(&signature::ED25519, key);
        key.verify(text, signature).is_ok()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_key_that_signed_a_text_is_said_to_have() {
        let (one, other) = ([1; 32], [2; 32]);
        let public = ed25519_public(&one).unwrap();
        let signature = ed25519_sign(&one, b"text").unwrap();
        assert!(ed25519_signed(&public, b"text", &signature));
        assert!(!ed25519_signed(&public, b"next", &signature));
        assert!(!ed25519_signed(
            &public,
            b"text",
            &ed25519_sign(&other, b"text").unwrap()
        ));
        assert!(!ed25519_signed(&public[1..], b"text", &signature));
    }

    fn hex<const N: usize>(text: &str) -> [u8; N] {
        std::array::from_fn(|i| u8::from_str_radix(&text[2 * i..2 * i + 2], 16).unwrap())
    }

    #[test]
    fn x25519_agrees_as_rfc_7748_says_and_refuses_a_key_that_everybody_shares() {
        let alice = hex("77076d0a7318a57d3c16c17251b26645df4c2f87ebc0992ab177fba51db92c2a");
        let bob = hex("5dab087e624a8a4b79e17f8b83800ee66f3bb1292618b6fd1c2f8b27ff88e0eb");
        let of_alice = x25519_public(&alice).unwrap();
        assert_eq!(
            of_alice,
            hex("8520f0098930a754748b7ddcb43ef75a0dbf3a0d26381af4eba4a98eaa9b4e6a")
        );
        let shared = hex("4a5d9d5ba4ce2de1728e3bf480350f25e07e21c947d19e3376f09b3c1e161742");
        assert_eq!(x25519_shared(&bob, &of_alice), Some(shared));
        assert_eq!(x25519_shared(&bob, &[0; 32]), None);
    }

    #[test]
    fn a_derived_key_is_rfc_5869s_and_the_parts_of_its_name_are_joined() {
        // Test case 1, and 3: no salt and no name.
        let made: [u8; 42] = derive(
            &hex::<13>("000102030405060708090a0b0c"),
            &[0x0b; 22],
            &[&hex::<4>("f0f1f2f3"), &hex::<6>("f4f5f6f7f8f9")],
        )
        .unwrap();
        assert_eq!(
            made,
            hex(
                "3cb25f25faacd57a90434f64d0362f2a2d2d0a90cf1a5a4c5db02d56ecc4c5bf34007208d5b887185865"
            )
        );
        let bare: [u8; 42] = derive(&[], &[0x0b; 22], &[]).unwrap();
        assert_eq!(
            bare,
            hex(
                "8da4e775a563c18f715f802a063c5a31b8a11f5c5ee1879ec3454e5f3c738d2d9d201395faa4b61a96c8"
            )
        );
    }

    #[test]
    fn a_sealed_text_opens_only_with_its_key_its_nonce_and_what_it_was_bound_to() {
        let (key, nonce) = ([7; 32], [1; NONCE]);
        let sealed = seal(&AES_256_GCM, &key, nonce, b"name", b"words").unwrap();
        assert_eq!(sealed.len(), 5 + 16);
        let opened = |key: &[u8], nonce, with: &[u8], sealed: Vec<u8>| {
            open(&AES_256_GCM, key, nonce, with, sealed)
        };
        assert_eq!(
            opened(&key, nonce, b"name", sealed.clone()).unwrap(),
            b"words"
        );
        assert_eq!(opened(&[8; 32], nonce, b"name", sealed.clone()), None);
        assert_eq!(opened(&key, [2; NONCE], b"name", sealed.clone()), None);
        assert_eq!(opened(&key, nonce, b"other", sealed.clone()), None);
        let mut bent = sealed;
        bent[0] ^= 1;
        assert_eq!(opened(&key, nonce, b"name", bent), None);
        assert_eq!(opened(&key, nonce, b"name", vec![1; 3]), None);
        assert_eq!(seal(&AES_256_GCM, &[7; 16], nonce, b"", b""), None);
    }
}
