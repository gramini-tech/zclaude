//! TLS 1.3 between two machines that know each other's key and nothing else: the raw public keys
//! of RFC 7250 on both sides, compared with what the vault says. Nothing is resumed, since a
//! resumed line would not be asked for its key again after a machine was removed.

use std::sync::Arc;

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::client::{AlwaysResolvesClientRawPublicKeys, Resumption};
use rustls::crypto::{CryptoProvider, verify_tls13_signature_with_raw_key};
use rustls::pki_types::{CertificateDer, ServerName, SubjectPublicKeyInfoDer, UnixTime};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::server::{AlwaysResolvesServerRawPublicKeys, NoServerSessionStorage};
use rustls::version::TLS13;
use rustls::{
    CertificateError, ClientConfig, DigitallySignedStruct, DistinguishedName, Error, ServerConfig,
    SignatureScheme,
};

use super::key::{Own, Public, provider};

/// Who asks on a line: the machine that dialled it, or the one that was dialled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Way {
    /// The dialler asks.
    Ask,
    /// The dialler answers: for a machine that nobody can dial.
    Serve,
}

impl Way {
    const fn protocol(self) -> &'static [u8] {
        match self {
            Self::Ask => b"cdeck-ask/1",
            Self::Serve => b"cdeck-serve/1",
        }
    }

    /// The way that both sides settled on.
    #[must_use]
    pub fn of(protocol: Option<&[u8]>) -> Option<Self> {
        [Self::Ask, Self::Serve]
            .into_iter()
            .find(|way| Some(way.protocol()) == protocol)
    }
}

/// Whose keys are accepted.
trait Known: Send + Sync {
    fn knows(&self, key: &Public) -> bool;
}

impl<F: Fn(&Public) -> bool + Send + Sync> Known for F {
    fn knows(&self, key: &Public) -> bool {
        self(key)
    }
}

/// Accepts a key that is known, and a signature made with it.
struct Pinned {
    known: Box<dyn Known>,
    provider: Arc<CryptoProvider>,
}

impl std::fmt::Debug for Pinned {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Pinned")
    }
}

impl Pinned {
    fn check(&self, key: &CertificateDer<'_>) -> Result<(), Error> {
        if self.known.knows(&Public::of(key)) {
            Ok(())
        } else {
            Err(CertificateError::ApplicationVerificationFailure.into())
        }
    }

    fn signed(
        &self,
        message: &[u8],
        key: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        verify_tls13_signature_with_raw_key(
            message,
            &SubjectPublicKeyInfoDer::from(key.as_ref()),
            signature,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

/// Never reached: only TLS 1.3 is offered.
fn too_old() -> Error {
    Error::General("only TLS 1.3 is spoken between machines".to_owned())
}

impl ServerCertVerifier for Pinned {
    fn verify_server_cert(
        &self,
        key: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        self.check(key).map(|()| ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        Err(too_old())
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        key: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        self.signed(message, key, signature)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.schemes()
    }

    fn requires_raw_public_keys(&self) -> bool {
        true
    }
}

impl ClientCertVerifier for Pinned {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        key: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: UnixTime,
    ) -> Result<ClientCertVerified, Error> {
        self.check(key).map(|()| ClientCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        Err(too_old())
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        key: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        self.signed(message, key, signature)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.schemes()
    }

    fn requires_raw_public_keys(&self) -> bool {
        true
    }
}

/// How to dial the machine whose key is `theirs`.
pub fn dialling(own: &Own, theirs: Public, way: Way) -> Result<Arc<ClientConfig>, Error> {
    let provider = provider();
    let pinned = Pinned {
        known: Box::new(move |key: &Public| *key == theirs),
        provider: Arc::clone(&provider),
    };
    let mut config = ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&TLS13])?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(pinned))
        .with_client_cert_resolver(Arc::new(AlwaysResolvesClientRawPublicKeys::new(
            Arc::clone(&own.certified),
        )));
    config.alpn_protocols = vec![way.protocol().to_vec()];
    config.resumption = Resumption::disabled();
    config.enable_sni = false;
    Ok(Arc::new(config))
}

/// How to be dialled by a machine whose key `knows` accepts at that moment.
pub fn dialled(
    own: &Own,
    knows: impl Fn(&Public) -> bool + Send + Sync + 'static,
) -> Result<Arc<ServerConfig>, Error> {
    let provider = provider();
    let pinned = Pinned {
        known: Box::new(knows),
        provider: Arc::clone(&provider),
    };
    let mut config = ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&TLS13])?
        .with_client_cert_verifier(Arc::new(pinned))
        .with_cert_resolver(Arc::new(AlwaysResolvesServerRawPublicKeys::new(
            Arc::clone(&own.certified),
        )));
    config.alpn_protocols = [Way::Ask, Way::Serve]
        .map(|way| way.protocol().to_vec())
        .to_vec();
    config.session_storage = Arc::new(NoServerSessionStorage {});
    config.send_tls13_tickets = 0;
    Ok(Arc::new(config))
}
