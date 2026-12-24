//! The conversation with a mail server. Ported from upstream's `src/base/net/smtpclient.cpp`.

use std::io::{self, ErrorKind};
use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use hmac::{Hmac, Mac};
use md5::Md5;
use rustls::pki_types::ServerName;
use rustls::{CertificateError, ClientConfig};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::{TcpStream, lookup_host};
use tokio::time::timeout;
use tokio_rustls::TlsConnector;

/// The time that Qt gives a connection to come about.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Encryption {
    None,
    StartTls,
    Smtps,
}

impl Encryption {
    pub fn default_port(self) -> i32 {
        match self {
            Self::None => 25,
            Self::StartTls => 587,
            Self::Smtps => 465,
        }
    }
}

#[derive(Debug)]
pub(crate) struct Server {
    pub host: String,
    pub port: i32,
    pub encryption: Encryption,
    /// Neither part is empty.
    pub credentials: Option<(String, String)>,
}

pub(crate) struct Envelope {
    pub from: String,
    pub to: Vec<String>,
    pub message: String,
}

#[derive(Debug, thiserror::Error)]
enum Failure {
    /// Upstream says nothing when the server hangs up, because some do that after a success too.
    #[error("the server hung up")]
    HungUp,
    #[error("{0}")]
    Text(String),
}

impl From<io::Error> for Failure {
    fn from(error: io::Error) -> Self {
        match error.kind() {
            ErrorKind::UnexpectedEof | ErrorKind::ConnectionReset | ErrorKind::BrokenPipe => Self::HungUp,
            _ => Self::Text(describe(&error)),
        }
    }
}

fn failed<T>(text: impl Into<String>) -> Result<T, Failure> {
    Err(Failure::Text(text.into()))
}

/// Qt's words for it.
fn describe(error: &io::Error) -> String {
    match error.kind() {
        ErrorKind::ConnectionRefused => "Connection refused".to_owned(),
        ErrorKind::TimedOut => "Connection timed out".to_owned(),
        ErrorKind::HostUnreachable => "Host unreachable".to_owned(),
        ErrorKind::NetworkUnreachable => "Network unreachable".to_owned(),
        _ => error.to_string().split(" (os error").next().unwrap_or_default().to_owned(),
    }
}

/// Hands one mail to the server. `warn` gets everything that goes wrong.
pub(crate) async fn deliver(
    server: &Server,
    tls: Option<Arc<ClientConfig>>,
    envelope: &Envelope,
    warn: &(impl Fn(&str) + Sync),
) {
    if let Err(Failure::Text(text)) = converse(server, tls, envelope, warn).await {
        warn(&text);
    }
}

async fn converse(
    server: &Server,
    tls: Option<Arc<ClientConfig>>,
    envelope: &Envelope,
    warn: &(impl Fn(&str) + Sync),
) -> Result<(), Failure> {
    let stream: Box<dyn Stream> = Box::new(connect(server).await?);
    let stream = if server.encryption == Encryption::Smtps {
        match encrypt(stream, server, tls.clone()).await {
            Err(Failure::Text(text)) => {
                warn(&text);
                return failed(
                    "Check the email server supports SMTPS (SMTP over SSL) and you are using the correct port",
                );
            }
            stream => stream?,
        }
    } else {
        stream
    };
    let mut line = Line(BufReader::new(stream));
    let greeting = line.reply().await?;
    if !greeting.is('2') {
        return failed(format!("Connection failed, unrecognized reply: {}", greeting.first()));
    }
    let mut extensions = line.introduce().await?;
    if server.encryption == Encryption::StartTls {
        if extensions.get("STARTTLS").is_none() {
            return failed("STARTTLS is required but was not offered by the server. Unable to send the email.");
        }
        if !line.ask("starttls").await?.has_code("220") {
            return failed("STARTTLS is required but was not enabled by the server. Unable to send the email.");
        }
        // This drops what the server sent before the encryption, which anyone could have written.
        line = Line(BufReader::new(encrypt(line.0.into_inner(), server, tls).await?));
        extensions = line.introduce().await?;
    }
    if let Some((user, password)) = &server.credentials
        && let Some(methods) = extensions.get("AUTH")
    {
        line.log_in(user, password, methods, warn).await?;
    }
    line.send_mail(envelope).await
}

async fn connect(server: &Server) -> Result<TcpStream, Failure> {
    // `QAbstractSocket::connectToHost` takes the lower half of the number.
    let port = server.port as u16;
    let Ok(addresses) = lookup_host((server.host.as_str(), port)).await else {
        return failed("Host not found");
    };
    let mut last = Failure::Text("Host not found".to_owned());
    for address in addresses {
        last = match timeout(CONNECT_TIMEOUT, TcpStream::connect(address)).await {
            Ok(Ok(stream)) => return Ok(stream),
            Ok(Err(error)) => error.into(),
            Err(_) => Failure::Text("Connection timed out".to_owned()),
        };
    }
    Err(last)
}

trait Stream: AsyncRead + AsyncWrite + Send + Unpin {}

impl<T: AsyncRead + AsyncWrite + Send + Unpin> Stream for T {}

async fn encrypt(
    stream: Box<dyn Stream>,
    server: &Server,
    tls: Option<Arc<ClientConfig>>,
) -> Result<Box<dyn Stream>, Failure> {
    let (Some(tls), Ok(name)) = (tls, ServerName::try_from(server.host.clone())) else {
        return failed("Error during SSL handshake");
    };
    match TlsConnector::from(tls).connect(name, stream).await {
        Ok(stream) => Ok(Box::new(stream)),
        Err(error) => match error.get_ref().and_then(|inner| inner.downcast_ref()) {
            Some(rustls::Error::InvalidCertificate(reason)) => failed(describe_certificate(reason)),
            Some(error) => failed(format!("Error during SSL handshake: {error}")),
            None => Err(error.into()),
        },
    }
}

/// Qt's words where `rustls` sees the same reason.
fn describe_certificate(reason: &CertificateError) -> String {
    match reason {
        CertificateError::NotValidForName | CertificateError::NotValidForNameContext { .. } => {
            "The host name did not match any of the valid hosts for this certificate".to_owned()
        }
        CertificateError::Expired | CertificateError::ExpiredContext { .. } => "The certificate has expired".to_owned(),
        CertificateError::NotValidYet | CertificateError::NotValidYetContext { .. } => {
            "The certificate is not yet valid".to_owned()
        }
        CertificateError::UnknownIssuer => "The certificate is self-signed or its issuer is not trusted".to_owned(),
        reason => format!("Error during SSL handshake: {reason}"),
    }
}

/// All lines of one answer. There is at least one.
struct Reply(Vec<String>);

impl Reply {
    fn first(&self) -> &str {
        self.0.first().map_or("", String::as_str)
    }

    fn is(&self, class: char) -> bool {
        self.first().starts_with(class)
    }

    fn has_code(&self, code: &str) -> bool {
        self.first().starts_with(code)
    }

    /// The text of the first line, after the code.
    fn text(&self) -> &str {
        self.first().get(4..).unwrap_or_default()
    }
}

/// What the server can do, with the parameters of each extension.
#[derive(Default)]
struct Extensions(Vec<(String, String)>);

impl Extensions {
    fn get(&self, name: &str) -> Option<&str> {
        self.0.iter().rfind(|(known, _)| known == name).map(|(_, parameters)| parameters.as_str())
    }
}

struct Line(BufReader<Box<dyn Stream>>);

impl Line {
    async fn say(&mut self, bytes: &[u8]) -> Result<(), Failure> {
        self.0.write_all(&[bytes, b"\r\n"].concat()).await?;
        Ok(self.0.flush().await?)
    }

    async fn ask(&mut self, command: &str) -> Result<Reply, Failure> {
        self.say(&latin1(command)).await?;
        self.reply().await
    }

    async fn reply(&mut self) -> Result<Reply, Failure> {
        let mut lines = Vec::new();
        loop {
            let mut line = Vec::new();
            self.0.read_until(b'\n', &mut line).await?;
            if line.pop() != Some(b'\n') {
                return Err(Failure::HungUp);
            }
            let line = String::from_utf8_lossy(line.strip_suffix(b"\r").unwrap_or(&line)).into_owned();
            let goes_on = line.as_bytes().get(3) == Some(&b'-');
            lines.push(line);
            if !goes_on {
                return Ok(Reply(lines));
            }
        }
    }

    async fn introduce(&mut self) -> Result<Extensions, Failure> {
        let host = nix::unistd::gethostname().ok().and_then(|name| name.into_string().ok());
        let host = host.filter(|name| !name.is_empty()).unwrap_or_else(|| "localhost".to_owned());
        let mut reply = self.ask(&format!("ehlo {host}")).await?;
        if !reply.has_code("250") {
            reply = self.ask(&format!("helo {host}")).await?;
        }
        if !reply.has_code("250") {
            return failed(format!("Both EHLO and HELO failed, msg: {}", reply.text()));
        }
        // The first line only greets.
        let extensions = reply.0.iter().skip(1).map(|line| {
            let line = line.get(4..).unwrap_or_default();
            let (name, parameters) = line.split_once(' ').unwrap_or((line, ""));
            (name.to_uppercase(), parameters.to_owned())
        });
        Ok(Extensions(extensions.collect()))
    }

    /// `methods` are those of the server.
    async fn log_in(
        &mut self,
        user: &str,
        password: &str,
        methods: &str,
        warn: &(impl Fn(&str) + Sync),
    ) -> Result<(), Failure> {
        let methods = methods.to_uppercase();
        let methods: Vec<&str> = methods.split(' ').filter(|method| !method.is_empty()).collect();
        let (user, password) = (latin1(user), latin1(password));
        let refused = |reply: &Reply| failed(format!("Authentication failed, msg: {}", reply.first()));
        let last = if methods.contains(&"CRAM-MD5") {
            let reply = self.ask("auth cram-md5").await?;
            if !reply.is('3') {
                return refused(&reply);
            }
            let challenge = BASE64_STANDARD.decode(reply.text().trim()).unwrap_or_default();
            let answer = [&user[..], b" ", hex(&hmac_md5(&password, &challenge)).as_bytes()].concat();
            self.ask(&BASE64_STANDARD.encode(answer)).await?
        } else if methods.contains(&"PLAIN") {
            let answer = [b"\0", &user[..], b"\0", &password[..]].concat();
            self.ask(&format!("auth plain {}", BASE64_STANDARD.encode(answer))).await?
        } else if methods.contains(&"LOGIN") {
            let mut reply = self.ask("auth login").await?;
            for secret in [user, password] {
                if !reply.is('3') {
                    return refused(&reply);
                }
                reply = self.ask(&BASE64_STANDARD.encode(secret)).await?;
            }
            reply
        } else {
            warn(&format!(
                "The SMTP server does not seem to support any of the authentications modes we support \
                 [CRAM-MD5|PLAIN|LOGIN], skipping authentication, knowing it is likely to fail... \
                 Server Auth Modes: {}",
                methods.join("|")
            ));
            return Ok(());
        };
        if last.is('2') { Ok(()) } else { refused(&last) }
    }

    async fn send_mail(&mut self, envelope: &Envelope) -> Result<(), Failure> {
        let rejected =
            |what: &str, reply: &Reply| failed(format!("<{what}> was rejected by server, msg: {}", reply.first()));
        let reply = self.ask(&format!("mail from:<{}>", envelope.from)).await?;
        if !reply.is('2') {
            return rejected("mail from", &reply);
        }
        for to in &envelope.to {
            let reply = self.ask(&format!("rcpt to:<{to}>")).await?;
            if !reply.is('2') {
                return rejected("rcpt to", &reply);
            }
        }
        let reply = self.ask("data").await?;
        if !reply.is('3') {
            return rejected("data", &reply);
        }
        // No line starts with a dot: the header lines start with a name and the body is base64.
        self.say(envelope.message.as_bytes()).await?;
        let reply = self.ask(".").await?;
        if !reply.is('2') {
            return failed(format!("Message was rejected by the server, error: {}", reply.first()));
        }
        self.say(b"QUIT").await?;
        Ok(self.0.shutdown().await?)
    }
}

/// `QString::toLatin1`, without control characters, which would end the command.
fn latin1(text: &str) -> Vec<u8> {
    let encode = |c: char| if c.is_ascii_control() { b' ' } else { u8::try_from(c).unwrap_or(b'?') };
    text.chars().map(encode).collect()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn hmac_md5(key: &[u8], message: &[u8]) -> [u8; 16] {
    let mut mac = Hmac::<Md5>::new_from_slice(key).expect("HMAC takes a key of any length");
    mac.update(message);
    mac.finalize().into_bytes().into()
}

#[cfg(test)]
mod tests {
    use super::{hex, hmac_md5};

    #[test]
    fn hmac_md5_gives_the_digests_of_rfc_2202() {
        let digest = |key: &[u8], message: &[u8]| hex(&hmac_md5(key, message));
        assert_eq!(digest(b"Jefe", b"what do ya want for nothing?"), "750c783e6ab0b503eaa86e310a5db738");
        assert_eq!(digest(&[0x0b; 16], b"Hi There"), "9294727a3638bb1c13f48ef8158bfc9d");
        let long = b"Test Using Larger Than Block-Size Key - Hash Key First";
        assert_eq!(digest(&[0xaa; 80], long), "6b1ab7fe4bd7bf8f0b62e6ce61b9d0cd");
    }
}
