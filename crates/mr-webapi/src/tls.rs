//! The certificate of the WebUI. Ported from `setupHttps` in upstream's `src/base/http/server.cpp`.

use std::fs;
use std::io::{self, Read};
use std::sync::Arc;

use mr_config::Utf8Path;
use tokio_rustls::TlsAcceptor;
use tokio_rustls::rustls::ServerConfig;
use tokio_rustls::rustls::crypto::ring;
use tokio_rustls::rustls::pki_types::pem::PemObject;
use tokio_rustls::rustls::pki_types::{CertificateDer, PrivateKeyDer};

/// Reads the PEM files of the certificate chain and its key. It blocks. The error says what is wrong
/// with them.
#[expect(deprecated, reason = "ring has no post-quantum key exchange, and the licences of its rival are not allowed")]
pub fn load(certificates: &Utf8Path, key: &Utf8Path) -> Result<TlsAcceptor, String> {
    let certificates: Vec<_> = CertificateDer::pem_slice_iter(&read(certificates)?)
        .collect::<Result<_, _>>()
        .map_err(|error| format!("{certificates}: {error}"))?;
    let key = PrivateKeyDer::from_pem_slice(&read(key)?).map_err(|error| format!("{key}: {error}"))?;
    let config = ServerConfig::builder_with_provider(Arc::new(ring::default_provider()))
        .with_safe_default_protocol_versions()
        .and_then(|builder| builder.with_no_client_auth().with_single_cert(certificates, key))
        .map_err(|error| error.to_string())?;
    Ok(TlsAcceptor::from(Arc::new(config)))
}

/// Whether the file has certificates in the form of PEM, and no broken ones.
pub fn has_certificates(file: &Utf8Path) -> bool {
    let parse = |bytes: Vec<u8>| CertificateDer::pem_slice_iter(&bytes).collect::<Result<Vec<_>, _>>();
    read(file).is_ok_and(|bytes| parse(bytes).is_ok_and(|certificates| !certificates.is_empty()))
}

pub fn has_private_key(file: &Utf8Path) -> bool {
    read(file).is_ok_and(|bytes| PrivateKeyDer::from_pem_slice(&bytes).is_ok())
}

fn read(path: &Utf8Path) -> Result<Vec<u8>, String> {
    const MAX_SIZE: u64 = 1024 * 1024;
    let read = || -> io::Result<Vec<u8>> {
        let mut bytes = Vec::new();
        fs::File::open(path)?.take(MAX_SIZE).read_to_end(&mut bytes)?;
        Ok(bytes)
    };
    read().map_err(|error| format!("{path}: {error}"))
}
