//! TLS 1.3 between two machines that know each other's key and nothing else: the raw public keys
//! of RFC 7250 on both sides, compared with what the fleet's store says. Only
//! a machine that asks to be let in ([`Way::Knock`]) may have any key. Nothing is resumed, since a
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

use rustls::sign::CertifiedKey;

use super::key::{Public, provider};

/// Who asks on a line: the machine that dialled it, or the one that was dialled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Way {
    /// The dialler asks.
    Ask,
    /// The dialler answers: for a machine that nobody can dial.
    Serve,
    /// The dialler is in no fleet with the other, and asks what any machine may ask.
    Knock,
}

/// What each is called in the handshake.
const WAYS: [(Way, &[u8]); 3] = [
    (Way::Ask, b"cdeck-ask/2"),
    (Way::Serve, b"cdeck-serve/2"),
    (Way::Knock, b"cdeck-knock/2"),
];

impl Way {
    fn protocol(self) -> &'static [u8] {
        let mut all = WAYS.iter();
        let one = all.find(|(way, _)| *way == self);
        one.map_or(&[], |(_, name)| *name)
    }

    /// The way that both sides settled on.
    #[must_use]
    pub fn of(protocol: Option<&[u8]>) -> Option<Self> {
        let mut all = WAYS.iter();
        let one = all.find(|(_, name)| Some(*name) == protocol);
        one.map(|(way, _)| *way)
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

/// How to dial the machine whose key is `theirs`; `None`: whoever answers.
pub fn dialling(
    own: &Arc<CertifiedKey>,
    theirs: Option<Public>,
    way: Way,
) -> Result<Arc<ClientConfig>, Error> {
    let provider = provider();
    let pinned = Pinned {
        known: Box::new(move |key: &Public| theirs.as_ref().is_none_or(|theirs| theirs == key)),
        provider: Arc::clone(&provider),
    };
    let mut config = ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&TLS13])?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(pinned))
        .with_client_cert_resolver(Arc::new(AlwaysResolvesClientRawPublicKeys::new(
            Arc::clone(own),
        )));
    config.alpn_protocols = vec![way.protocol().to_vec()];
    config.resumption = Resumption::disabled();
    config.enable_sni = false;
    Ok(Arc::new(config))
}

/// How to be dialled in one of `ways`, by a machine whose key `knows` accepts at that moment.
pub fn dialled(
    own: &Arc<CertifiedKey>,
    ways: &[Way],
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
            Arc::clone(own),
        )));
    config.alpn_protocols = ways.iter().map(|way| way.protocol().to_vec()).collect();
    config.session_storage = Arc::new(NoServerSessionStorage {});
    config.send_tls13_tickets = 0;
    Ok(Arc::new(config))
}
