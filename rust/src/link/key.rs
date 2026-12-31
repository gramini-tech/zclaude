//! This machine's key as a line uses it. The other side knows the public half from the fleet's store;
//! there is no certificate.

use std::sync::Arc;

use rustls::crypto::{CryptoProvider, aws_lc_rs};
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};
use rustls::sign::CertifiedKey;

use crate::fleet::keys::Keys;
pub use crate::fleet::keys::Public;

/// An Ed25519 private key in PKCS #8, up to its 32 bytes.
const PKCS8: [u8; 16] = [
    0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x04, 0x22, 0x04, 0x20,
];

/// The cryptography of every line.
#[must_use]
pub fn provider() -> Arc<CryptoProvider> {
    Arc::new(aws_lc_rs::default_provider())
}

pub fn own(keys: &Keys) -> Result<Arc<CertifiedKey>, String> {
    let der = [&PKCS8[..], keys.seed()].concat();
    let signing = aws_lc_rs::sign::any_eddsa_type(&PrivatePkcs8KeyDer::from(der));
    let public = CertificateDer::from(keys.line.der().to_vec());
    let signing = signing.map_err(|error| error.to_string())?;
    Ok(Arc::new(CertifiedKey::new(vec![public], signing)))
}
