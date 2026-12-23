//! TLS, with the platform's verification or one pinned certificate.

use std::sync::{Arc, OnceLock};

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, WebPkiSupportedAlgorithms};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{CertificateError, ClientConfig, DigitallySignedStruct, Error, SignatureScheme};
use rustls_platform_verifier::Verifier;
use sha2::{Digest, Sha256};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;

use crate::settings::Fingerprint;

/// Why a TLS session could not be set up.
#[derive(Debug)]
pub(crate) enum TlsFailure {
    /// The certificate was refused: this one, when the server showed any.
    Certificate(Option<Fingerprint>),
    Transport,
}

pub(crate) async fn connect(
    tcp: TcpStream,
    host: &str,
    pinned: Option<Fingerprint>,
) -> Result<TlsStream<TcpStream>, TlsFailure> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let name = ServerName::try_from(host.to_owned()).map_err(|_| TlsFailure::Transport)?;
    let builder = ClientConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .map_err(|_| TlsFailure::Transport)?;
    let inner: Arc<dyn ServerCertVerifier> = match pinned {
        Some(pinned) => Arc::new(Pinned::new(pinned, &provider)),
        None => Arc::new(Verifier::new(provider).map_err(|_| TlsFailure::Transport)?),
    };
    let shown = Arc::new(OnceLock::new());
    let config = builder
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(Noting {
            inner,
            shown: shown.clone(),
        }))
        .with_no_client_auth();
    TlsConnector::from(Arc::new(config))
        .connect(name, tcp)
        .await
        .map_err(|error| {
            let refused = error
                .get_ref()
                .and_then(|e| e.downcast_ref::<Error>())
                .is_some_and(|e| matches!(e, Error::InvalidCertificate(_)));
            // The pinned one, shown without its key, is not another one to
            // confirm: someone else is answering.
            if refused && (pinned.is_none() || pinned != shown.get().copied()) {
                TlsFailure::Certificate(shown.get().copied())
            } else {
                TlsFailure::Transport
            }
        })
}

/// Leaves every decision to `inner`, and notes the certificate shown: the
/// user may be asked about it.
#[derive(Debug)]
struct Noting {
    inner: Arc<dyn ServerCertVerifier>,
    shown: Arc<OnceLock<Fingerprint>>,
}

impl ServerCertVerifier for Noting {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        let _ = self.shown.set(fingerprint(end_entity));
        self.inner
            .verify_server_cert(end_entity, intermediates, server_name, ocsp_response, now)
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        self.inner.verify_tls12_signature(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        self.inner.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.inner.supported_verify_schemes()
    }
}

fn fingerprint(certificate: &CertificateDer<'_>) -> Fingerprint {
    Fingerprint(Sha256::digest(certificate.as_ref()).into())
}

/// Accepts one certificate, whatever its name, issuer or dates. The
/// handshake signature is verified: the server must hold its key.
#[derive(Debug)]
struct Pinned {
    fingerprint: Fingerprint,
    algorithms: WebPkiSupportedAlgorithms,
}

impl Pinned {
    fn new(fingerprint: Fingerprint, provider: &CryptoProvider) -> Self {
        Self {
            fingerprint,
            algorithms: provider.signature_verification_algorithms,
        }
    }
}

impl ServerCertVerifier for Pinned {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        if fingerprint(end_entity) == self.fingerprint {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(Error::InvalidCertificate(
                CertificateError::ApplicationVerificationFailure,
            ))
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algorithms.supported_schemes()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use rcgen::{CertifiedKey, generate_simple_self_signed};
    use rustls::ServerConfig;
    use rustls::pki_types::PrivateKeyDer;
    use rustls::version::{TLS12, TLS13};
    use tokio::net::TcpListener;
    use tokio_rustls::TlsAcceptor;

    use super::*;

    #[derive(Debug)]
    struct Always(Arc<rustls::sign::CertifiedKey>);

    impl rustls::server::ResolvesServerCert for Always {
        fn resolve(
            &self,
            _: rustls::server::ClientHello<'_>,
        ) -> Option<Arc<rustls::sign::CertifiedKey>> {
            Some(self.0.clone())
        }
    }

    /// A server with an invented certificate, and its fingerprint. A thief
    /// shows the certificate without having its key.
    pub(crate) fn acceptor(
        thief: bool,
        version: &'static rustls::SupportedProtocolVersion,
    ) -> (TlsAcceptor, Fingerprint) {
        let new = || generate_simple_self_signed(vec!["mail.example.com".into()]).unwrap();
        let CertifiedKey { cert, signing_key } = new();
        let key = if thief {
            new().signing_key
        } else {
            signing_key
        };
        let der = cert.der().clone();
        let print = fingerprint(&der);
        let key = PrivateKeyDer::try_from(key.serialize_der()).unwrap();
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let key = provider.key_provider.load_private_key(key).unwrap();
        let shown = rustls::sign::CertifiedKey::new(vec![der], key);
        let config = ServerConfig::builder_with_provider(provider)
            .with_protocol_versions(&[version])
            .unwrap()
            .with_no_client_auth()
            .with_cert_resolver(Arc::new(Always(Arc::new(shown))));
        (TlsAcceptor::from(Arc::new(config)), print)
    }

    async fn serve(acceptor: Option<TlsAcceptor>) -> TcpStream {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            if let Some(acceptor) = acceptor {
                let _ = acceptor.accept(tcp).await;
            }
        });
        TcpStream::connect(address).await.unwrap()
    }

    /// A loopback TLS server for one connection, and its fingerprint.
    async fn server() -> (TcpStream, Fingerprint) {
        let (acceptor, print) = acceptor(false, &TLS13);
        (serve(Some(acceptor)).await, print)
    }

    #[tokio::test]
    async fn a_pinned_certificate_shown_without_its_key_is_refused() {
        for version in [&TLS12, &TLS13] {
            for thief in [false, true] {
                let (acceptor, print) = acceptor(thief, version);
                let tcp = serve(Some(acceptor)).await;
                let connected = connect(tcp, "mail.example.com", Some(print)).await;
                match connected {
                    Ok(_) => assert!(!thief, "{version:?}"),
                    // Not `Certificate`: the user would be asked to confirm
                    // the one they already did.
                    Err(failure) => {
                        assert!(
                            thief && matches!(failure, TlsFailure::Transport),
                            "{version:?}"
                        );
                    }
                }
            }
        }
    }

    #[tokio::test]
    async fn a_connection_closed_during_the_handshake_blames_no_certificate() {
        let tcp = serve(None).await;
        assert!(matches!(
            connect(tcp, "mail.example.com", None).await,
            Err(TlsFailure::Transport)
        ));
    }

    #[tokio::test]
    async fn the_pinned_certificate_is_accepted_whatever_its_name() {
        let (tcp, print) = server().await;
        assert!(connect(tcp, "127.0.0.1", Some(print)).await.is_ok());
    }

    #[tokio::test]
    async fn another_certificate_than_the_pinned_one_is_refused() {
        let (tcp, print) = server().await;
        let other = Fingerprint([7; 32]);
        assert!(matches!(
            connect(tcp, "mail.example.com", Some(other)).await,
            Err(TlsFailure::Certificate(Some(shown))) if shown == print
        ));
    }

    #[tokio::test]
    async fn an_unknown_certificate_is_refused() {
        let (tcp, print) = server().await;
        assert!(matches!(
            connect(tcp, "mail.example.com", None).await,
            Err(TlsFailure::Certificate(Some(shown))) if shown == print
        ));
    }
}
