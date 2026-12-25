//! What a machine proves itself with on a line: an Ed25519 key made from its device key, so that
//! a machine has one identity and nothing more to keep. The other side knows the public half from
//! the vault; there is no certificate.

use std::sync::Arc;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use rustls::crypto::{CryptoProvider, aws_lc_rs};
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};
use rustls::sign::CertifiedKey;

use crate::sync::crypto::DeviceKey;

const USE: &[u8] = b"cdeck-link-v1";
/// An Ed25519 private key in PKCS #8, up to its 32 bytes.
const PKCS8: [u8; 16] = [
    0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x04, 0x22, 0x04, 0x20,
];

/// The public half, as DER.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Public(Vec<u8>);

impl Public {
    #[must_use]
    pub fn of(der: &[u8]) -> Self {
        Self(der.to_vec())
    }

    #[must_use]
    pub fn to_text(&self) -> String {
        STANDARD.encode(&self.0)
    }

    #[must_use]
    pub fn from_text(text: &str) -> Option<Self> {
        STANDARD
            .decode(text)
            .ok()
            .filter(|der| !der.is_empty())
            .map(Self)
    }

    #[must_use]
    pub fn der(&self) -> &[u8] {
        &self.0
    }
}

/// This machine's key.
#[derive(Clone)]
pub struct Own {
    pub(super) certified: Arc<CertifiedKey>,
    pub public: Public,
}

/// The cryptography of every line.
#[must_use]
pub fn provider() -> Arc<CryptoProvider> {
    Arc::new(aws_lc_rs::default_provider())
}

impl Own {
    /// The key that belongs to `device`.
    pub fn of(device: &DeviceKey) -> Result<Self, String> {
        let mut der = PKCS8.to_vec();
        der.extend_from_slice(&device.derive(USE).map_err(|e| e.to_string())?);
        let signing = aws_lc_rs::sign::any_eddsa_type(&PrivatePkcs8KeyDer::from(der))
            .map_err(|e| e.to_string())?;
        let public = signing
            .public_key()
            .ok_or("the key has no public half")?
            .to_vec();
        Ok(Self {
            public: Public::of(&public),
            certified: Arc::new(CertifiedKey::new(
                vec![CertificateDer::from(public)],
                signing,
            )),
        })
    }
}
