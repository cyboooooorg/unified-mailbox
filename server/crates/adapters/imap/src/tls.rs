//! TLS, with the platform's verification or one pinned certificate.

use std::sync::Arc;

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, WebPkiSupportedAlgorithms};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{CertificateError, ClientConfig, DigitallySignedStruct, Error, SignatureScheme};
use rustls_platform_verifier::BuilderVerifierExt;
use sha2::{Digest, Sha256};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;

use crate::settings::Fingerprint;

/// Why a TLS session could not be set up.
#[derive(Debug)]
pub(crate) enum TlsFailure {
    Certificate,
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
    let config = match pinned {
        Some(pinned) => builder
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(Pinned::new(pinned, &provider)))
            .with_no_client_auth(),
        None => builder
            .with_platform_verifier()
            .map_err(|_| TlsFailure::Transport)?
            .with_no_client_auth(),
    };
    TlsConnector::from(Arc::new(config))
        .connect(name, tcp)
        .await
        .map_err(|error| {
            let refused = error
                .get_ref()
                .and_then(|e| e.downcast_ref::<Error>())
                .is_some_and(|e| matches!(e, Error::InvalidCertificate(_)));
            if refused {
                TlsFailure::Certificate
            } else {
                TlsFailure::Transport
            }
        })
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
mod tests {
    use rcgen::{CertifiedKey, generate_simple_self_signed};
    use rustls::ServerConfig;
    use rustls::pki_types::PrivateKeyDer;
    use tokio::net::TcpListener;
    use tokio_rustls::TlsAcceptor;

    use super::*;

    /// A loopback TLS server for one connection, and its fingerprint.
    async fn server() -> (TcpStream, Fingerprint) {
        let CertifiedKey { cert, signing_key } =
            generate_simple_self_signed(vec!["mail.example.com".into()]).unwrap();
        let der = cert.der().clone();
        let print = fingerprint(&der);
        let key = PrivateKeyDer::try_from(signing_key.serialize_der()).unwrap();
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let config = ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![der], key)
            .unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            let _ = TlsAcceptor::from(Arc::new(config)).accept(tcp).await;
        });
        (TcpStream::connect(address).await.unwrap(), print)
    }

    #[tokio::test]
    async fn the_pinned_certificate_is_accepted_whatever_its_name() {
        let (tcp, print) = server().await;
        assert!(connect(tcp, "127.0.0.1", Some(print)).await.is_ok());
    }

    #[tokio::test]
    async fn another_certificate_than_the_pinned_one_is_refused() {
        let (tcp, _) = server().await;
        let other = Fingerprint([7; 32]);
        assert!(matches!(
            connect(tcp, "mail.example.com", Some(other)).await,
            Err(TlsFailure::Certificate)
        ));
    }

    #[tokio::test]
    async fn an_unknown_certificate_is_refused() {
        let (tcp, _) = server().await;
        assert!(matches!(
            connect(tcp, "mail.example.com", None).await,
            Err(TlsFailure::Certificate)
        ));
    }
}
