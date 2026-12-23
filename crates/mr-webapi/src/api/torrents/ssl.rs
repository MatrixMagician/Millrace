//! Certificates of torrents that only talk TLS. Ported from upstream's `sslparameters.cpp` and
//! `sslkey.cpp`, which leave the reading to Qt.

use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use mr_core::SslParameters;
use serde_json::{Value, json};

use crate::api::{Request, parse};

const KEYS: [&str; 3] = ["ssl_certificate", "ssl_private_key", "ssl_dh_params"];

/// What cannot be read stays empty.
pub fn from_request(request: &Request) -> SslParameters {
    let [certificate, private_key, dh_params] = KEYS.map(|key| request.text(key));
    SslParameters {
        certificate: pem(certificate, &["CERTIFICATE"]).unwrap_or_default().into_bytes(),
        private_key: pem(private_key, &["EC PRIVATE KEY", "RSA PRIVATE KEY", "PRIVATE KEY"])
            .unwrap_or_default()
            .into_bytes(),
        dh_params: parse::to_latin1(dh_params),
    }
}

pub fn is_complete(ssl: &SslParameters) -> bool {
    !(ssl.certificate.is_empty() || ssl.private_key.is_empty() || ssl.dh_params.is_empty())
}

pub fn to_json(ssl: &SslParameters) -> Value {
    let [certificate, private_key, dh_params] = KEYS;
    json!({
        certificate: parse::from_latin1(&ssl.certificate),
        private_key: parse::from_latin1(&ssl.private_key),
        dh_params: parse::from_latin1(&ssl.dh_params),
    })
}

/// Finds the first block with one of the labels, checks it and lays it out anew.
fn pem(text: &str, labels: &[&str]) -> Option<String> {
    labels.iter().find_map(|label| {
        let (begin, end) = (format!("-----BEGIN {label}-----"), format!("-----END {label}-----"));
        let (base64, _) = text.split_once(&begin)?.1.split_once(&end)?;
        let base64: String = base64.split_ascii_whitespace().collect();
        let der = BASE64_STANDARD.decode(&base64).ok()?;
        is_sequence(&der).then(|| {
            let lines: Vec<&str> =
                base64.as_bytes().chunks(64).map(|line| str::from_utf8(line).unwrap_or_default()).collect();
            format!("{begin}\n{}\n{end}\n", lines.join("\n"))
        })
    })
}

/// Whether the bytes are one DER sequence and nothing else.
fn is_sequence(der: &[u8]) -> bool {
    let [0x30, length, rest @ ..] = der else { return false };
    if *length < 0x80 {
        return rest.len() == usize::from(*length);
    }
    let Some((length, content)) = rest.split_at_checked(usize::from(length & 0x7f)) else { return false };
    length.len() <= 4 && content.len() == length.iter().fold(0, |sum, byte| sum << 8 | usize::from(*byte))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{from_request, is_complete, to_json};
    use crate::api::Request;

    /// Upstream accepted this pair and gave it back in this form.
    const CERTIFICATE: &str = "-----BEGIN CERTIFICATE-----
MIIBTDCB8qADAgECAhQrA80c7mDLMdPFJWd2+ZNQv2+n5zAKBggqhkjOPQQDAjAM
MQowCAYDVQQDDAF4MB4XDTI2MTIyMzE3MjAyN1oXDTM2MTIyMDE3MjAyN1owDDEK
MAgGA1UEAwwBeDBZMBMGByqGSM49AgEGCCqGSM49AwEHA0IABLtrXKXtCj3oklFh
ACbViuGIzHp+YZUxIY+QmtpRYspGLFpcVZbeW8FIQcWGqVl2rRE2wBlhcNAjX83n
l5mwm9yjMjAwMB0GA1UdDgQWBBSN/tr5C+tPPkE/ARZHqfI35tBkVTAPBgNVHRMB
Af8EBTADAQH/MAoGCCqGSM49BAMCA0kAMEYCIQCC8/P/aRyRZjho0C7agXVPii7h
SkVwaXCix4+D1v7pTQIhALGIVzKAaqaoG1npCNsxUAX3lnHhCD+qwjrFjNdPNuCf
-----END CERTIFICATE-----
";
    const KEY: &str = "-----BEGIN EC PRIVATE KEY-----
MHcCAQEEIBMgu2CgmzsXllJOV15gwiFr4hW5HYL3uJ+4f8WSbUi0oAoGCCqGSM49
AwEHoUQDQgAEu2tcpe0KPeiSUWEAJtWK4YjMen5hlTEhj5Ca2lFiykYsWlxVlt5b
wUhBxYapWXatETbAGWFw0CNfzeeXmbCb3A==
-----END EC PRIVATE KEY-----
";

    fn request(certificate: &str, key: &str, dh: &str) -> Request {
        let params = [("ssl_certificate", certificate), ("ssl_private_key", key), ("ssl_dh_params", dh)];
        let params = params.map(|(name, value)| (name.to_owned(), value.to_owned())).into();
        Request { params, ..Request::default() }
    }

    #[test]
    fn a_pair_comes_back_laid_out() {
        for (certificate, key) in [
            (CERTIFICATE.to_owned(), KEY.to_owned()),
            (format!("junk before\n{CERTIFICATE}junk"), format!("{KEY}\n\n")),
            (CERTIFICATE.replace('\n', "\r\n"), KEY.to_owned()),
        ] {
            let ssl = from_request(&request(&certificate, &key, "dh \u{e9}"));
            assert!(is_complete(&ssl));
            let expected =
                json!({"ssl_certificate": CERTIFICATE, "ssl_private_key": KEY, "ssl_dh_params": "dh \u{e9}"});
            assert_eq!(to_json(&ssl), expected);
        }
    }

    #[test]
    fn what_upstream_refuses() {
        let damaged = CERTIFICATE.replace("MdPFJW", "MdPFAJW");
        for (certificate, key, dh) in
            [("x", KEY, "d"), (CERTIFICATE, "x", "d"), (CERTIFICATE, KEY, ""), (&damaged, KEY, "d"), ("", "", "")]
        {
            assert!(!is_complete(&from_request(&request(certificate, key, dh))));
        }
    }
}
