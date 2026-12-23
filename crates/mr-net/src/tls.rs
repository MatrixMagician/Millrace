//! The TLS settings of downloads, with upstream's `ignore_ssl_errors` from
//! `src/base/net/downloadmanager.cpp`.

use std::sync::{Arc, LazyLock};

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, verify_tls12_signature, verify_tls13_signature};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, Error, RootCertStore, SignatureScheme};
use rustls_platform_verifier::Verifier;

/// Built once, as reading the system's certificates takes a while.
static CHECKED: LazyLock<Option<ClientConfig>> = LazyLock::new(|| config(false));
static UNCHECKED: LazyLock<Option<ClientConfig>> = LazyLock::new(|| config(true));

/// `None` only if `ring` lacked the default protocol versions.
pub(crate) fn client_config(ignore_errors: bool) -> Option<ClientConfig> {
    if ignore_errors { UNCHECKED.clone() } else { CHECKED.clone() }
}

// `ring` over `aws-lc-rs`, whose licences `deny.toml` does not allow. It has no post-quantum key exchange.
#[expect(deprecated, reason = "rustls deprecates its ring provider for that reason")]
fn config(ignore_errors: bool) -> Option<ClientConfig> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let builder =
        ClientConfig::builder_with_provider(Arc::clone(&provider)).with_safe_default_protocol_versions().ok()?;
    let verifier: Arc<dyn ServerCertVerifier> = if ignore_errors {
        Arc::new(Unchecked(provider))
    } else {
        match Verifier::new(provider) {
            Ok(verifier) => Arc::new(verifier),
            // Without system certificates every HTTPS download fails, and plain HTTP still works.
            Err(_) => return Some(builder.with_root_certificates(RootCertStore::empty()).with_no_client_auth()),
        }
    };
    Some(builder.dangerous().with_custom_certificate_verifier(verifier).with_no_client_auth())
}

/// Accepts every certificate. The handshake signatures are still checked.
#[derive(Debug)]
struct Unchecked(Arc<CryptoProvider>);

impl ServerCertVerifier for Unchecked {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        verify_tls12_signature(message, cert, dss, &self.0.signature_verification_algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        verify_tls13_signature(message, cert, dss, &self.0.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}
