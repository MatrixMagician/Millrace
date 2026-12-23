//! Upstream's words for what went wrong, from `src/base/net/downloadhandlerimpl.cpp`, and the choice
//! among them that its Qt network stack makes.

use std::error::Error as _;
use std::io;

use crate::DownloadError;
use crate::proxy::Kind;

pub(crate) const HOST_NOT_FOUND: &str = "The remote host name was not found (invalid hostname)";
pub(crate) const CANCELED: &str = "The operation was canceled";
pub(crate) const CLOSED: &str =
    "The remote server closed the connection prematurely, before the entire reply was received and processed";
pub(crate) const BAD_CONTENT: &str = "An unknown error related to the remote content was detected";
pub(crate) const PROXY_HOST_NOT_FOUND: &str = "The proxy host name was not found";
pub(crate) const UNKNOWN_NETWORK: &str = "An unknown network-related error was detected";
const REFUSED: &str = "The remote server refused the connection";
const PROXY_REFUSED: &str = "The connection to the proxy server was refused";
const PROXY_AUTHENTICATION: &str =
    "The proxy requires authentication in order to honor the request but did not accept any credentials offered";
const TLS_FAILED: &str = "SSL/TLS handshake failed";
const TIMED_OUT: &str = "The connection to the remote server timed out";

pub(crate) fn text(text: impl Into<String>) -> DownloadError {
    DownloadError(text.into())
}

/// The message for an HTTP status of 400 or above.
pub(crate) fn status(code: u16) -> DownloadError {
    text(match code {
        400 | 418 => "The requested operation is invalid for this protocol",
        401 => {
            "The remote server requires authentication to serve the content but the credentials provided were not accepted (401)"
        }
        403 => "The access to the remote content was denied (403)",
        404 => "The remote content was not found at the server (404)",
        405 => "The operation requested on the remote content is not permitted",
        407 => PROXY_AUTHENTICATION,
        409 | 410 => "Unknown error",
        ..500 => BAD_CONTENT,
        _ => "Unknown error",
    })
}

/// `tokio-rustls` wraps its error in one `io::Error` or more.
fn carries_tls_error(error: &io::Error) -> bool {
    error
        .get_ref()
        .is_some_and(|inner| inner.is::<rustls::Error>() || inner.downcast_ref().is_some_and(carries_tls_error))
}

/// The message for a request that got no answer.
pub(crate) fn transport(error: &reqwest::Error, proxy: Option<Kind>) -> DownloadError {
    // The causes as their `Debug` text, which unlike `source` reaches into a SOCKS error.
    let mut causes = String::new();
    let mut io_kind = None;
    let mut tls = false;
    let mut cause = error.source();
    while let Some(current) = cause {
        causes.push_str(&format!("{current}\n{current:?}\n"));
        if let Some(io) = current.downcast_ref::<io::Error>() {
            io_kind = Some(io.kind());
            tls |= carries_tls_error(io);
        }
        tls |= current.is::<rustls::Error>();
        cause = current.source();
    }
    let has = |part: &str| causes.contains(part);
    let via_proxy = proxy.is_some();
    text(if tls {
        TLS_FAILED
    } else if has("proxy authorization required") || has("Auth(") {
        PROXY_AUTHENTICATION
    } else if has("Command(ConnectionRefused)") {
        REFUSED
    } else if has("Command(HostUnreachable)") {
        HOST_NOT_FOUND
    } else if has("tunnel error: unsuccessful") {
        UNKNOWN_NETWORK
    } else if has("dns error") {
        if via_proxy { PROXY_HOST_NOT_FOUND } else { HOST_NOT_FOUND }
    } else if io_kind == Some(io::ErrorKind::ConnectionRefused) || has("ConnectionRefused") {
        if via_proxy { PROXY_REFUSED } else { REFUSED }
    } else if io_kind == Some(io::ErrorKind::TimedOut) {
        TIMED_OUT
    } else if error.is_connect() {
        UNKNOWN_NETWORK
    } else {
        CLOSED
    })
}
