//! A client that sends raw bytes. It does what `record.py` does.

use std::io::Read;
use std::net::Ipv4Addr;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use flate2::read::GzDecoder;
use regex::{Captures, Regex};
use serde::Deserialize;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_rustls::TlsConnector;
use tokio_rustls::rustls::pki_types::pem::PemObject;
use tokio_rustls::rustls::pki_types::{CertificateDer, ServerName};
use tokio_rustls::rustls::{ClientConfig, RootCertStore, crypto::ring};

/// Longer than any answer takes, also on a busy machine.
const SILENCE: Duration = Duration::from_secs(20);

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Answer<B = String> {
    pub status: String,
    pub headers: Vec<(String, String)>,
    pub body: B,
}

#[derive(Debug, PartialEq, Eq, Deserialize)]
pub struct Answers {
    pub answers: Vec<Answer>,
    pub closed: bool,
}

impl<B> Answer<B> {
    pub fn header(&self, name: &str) -> &str {
        self.headers.iter().find(|(known, _)| known == name).map_or("", |(_, value)| value)
    }
}

impl Answers {
    pub fn status(&self) -> Option<u16> {
        self.answers.first()?.status.split(' ').nth(1)?.parse().ok()
    }

    /// Upstream leaves out the name of a good status, and sends a length and a header without a name
    /// where hyper does not.
    pub fn without_oddities(mut self) -> Self {
        for answer in &mut self.answers {
            let names = [("200 ", "200 OK"), ("202 ", "202 Accepted"), ("204 ", "204 No Content")];
            for (without, with) in names {
                if answer.status == format!("HTTP/1.1 {without}") {
                    answer.status = format!("HTTP/1.1 {with}");
                    if without == "204 " {
                        answer.headers.retain(|(name, _)| name != "content-length");
                    }
                }
            }
            answer.headers.retain(|(name, _)| !name.is_empty());
        }
        self
    }
}

pub fn to_latin1(text: &str) -> Vec<u8> {
    text.chars().map(|c| u8::try_from(c).unwrap_or(b'?')).collect()
}

pub fn from_latin1(bytes: &[u8]) -> String {
    bytes.iter().copied().map(char::from).collect()
}

trait Stream: AsyncRead + AsyncWrite + Unpin + Send + Sync {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send + Sync> Stream for T {}

pub struct Connection(Box<dyn Stream>);

impl Connection {
    /// Waits until the server closes it.
    pub async fn closed(&mut self) -> Result<()> {
        let mut rest = Vec::new();
        // A connection that was reset is closed too.
        let _ = timeout(SILENCE, self.0.read_to_end(&mut rest)).await.context("still open")?;
        Ok(())
    }

    pub async fn closed_after(&mut self, text: &str) -> Result<()> {
        self.0.write_all(text.as_bytes()).await?;
        self.closed().await
    }
}

pub struct Client {
    port: u16,
    tls: Option<TlsConnector>,
    cookies: Vec<String>,
    kept: Option<Connection>,
}

impl Client {
    pub fn new(port: u16) -> Self {
        Self { port, tls: None, cookies: Vec::new(), kept: None }
    }

    /// Speaks HTTPS from now on.
    #[expect(deprecated, reason = "the program uses ring too")]
    pub fn trust(&mut self, certificate: &[u8]) -> Result<()> {
        let mut roots = RootCertStore::empty();
        roots.add(CertificateDer::from_pem_slice(certificate)?)?;
        let config = ClientConfig::builder_with_provider(Arc::new(ring::default_provider()))
            .with_safe_default_protocol_versions()?
            .with_root_certificates(roots)
            .with_no_client_auth();
        self.tls = Some(Arc::new(config).into());
        Ok(())
    }

    pub async fn connect(&self) -> Result<Connection> {
        let stream = TcpStream::connect((Ipv4Addr::LOCALHOST, self.port)).await?;
        Ok(Connection(match &self.tls {
            None => Box::new(stream),
            Some(tls) => Box::new(tls.connect(ServerName::try_from("localhost")?, stream).await?),
        }))
    }

    /// Sends on a connection of its own.
    pub async fn send(&mut self, request: &str) -> Result<Answers> {
        let mut connection = self.connect().await?;
        self.send_on(&mut connection, request).await
    }

    pub async fn send_on(&mut self, connection: &mut Connection, request: &str) -> Result<Answers> {
        let numbered = Regex::new(r"\{cookie:(\d+)\}")?;
        let cookie = |index: usize| self.cookies.get(index).cloned().unwrap_or_default();
        let request = request.replace("{port}", &self.port.to_string());
        let request = request.replace("{cookie}", &cookie(self.cookies.len().saturating_sub(1)));
        let request = numbered.replace_all(&request, |found: &Captures| cookie(found[1].parse().unwrap_or(usize::MAX)));
        // The server may refuse a request before it has all of it.
        let _ = connection.0.write_all(&to_latin1(&request)).await;

        let is_head = request.starts_with("HEAD");
        let expected = if request.matches("HTTP/1.1\r\n").count() > 1 { 2 } else { 1 };
        let (mut data, mut closed) = (Vec::new(), false);
        let mut answers = Vec::new();
        let mut buffer = vec![0; 64 * 1024];
        while !closed {
            // An answer is complete long before the silence is over, but the end of the connection may follow it.
            let patience = if answers.len() >= expected { Duration::from_millis(50) } else { SILENCE };
            match timeout(patience, connection.0.read(&mut buffer)).await {
                Ok(Ok(0) | Err(_)) => closed = true,
                Ok(Ok(length)) => data.extend_from_slice(&buffer[..length]),
                Err(_) => break,
            }
            answers = parse(&data, is_head)?;
        }
        let cookies = answers.iter().map(|answer| answer.header("set-cookie")).filter(|cookie| !cookie.is_empty());
        self.cookies.extend(cookies.filter_map(|cookie| Some(cookie.split_once(';')?.0.to_owned())));
        let text = |answer: Answer<Vec<u8>>| Answer {
            status: answer.status,
            headers: answer.headers,
            body: from_latin1(&answer.body),
        };
        Ok(Answers { answers: answers.into_iter().map(text).collect(), closed })
    }

    pub async fn log_in(&mut self, password: &str) -> Result<()> {
        let body = format!("username=admin&password={password}");
        let head = "POST /api/v2/auth/login HTTP/1.1\r\nHost: a\r\nContent-Type: application/x-www-form-urlencoded";
        let answers = self.send(&format!("{head}\r\nContent-Length: {}\r\n\r\n{body}", body.len())).await?;
        ensure!(answers.status() == Some(204), "{answers:?}");
        Ok(())
    }

    /// Gets a file on a connection that stays open.
    pub async fn fetch(&mut self, path: &str) -> Result<Answer<Vec<u8>>> {
        if self.kept.is_none() {
            self.kept = Some(self.connect().await?);
        }
        let connection = self.kept.as_mut().context("just connected")?;
        connection.0.write_all(format!("GET /{path} HTTP/1.1\r\nHost: a\r\n\r\n").as_bytes()).await?;
        let mut data = Vec::new();
        loop {
            let length = connection.0.read_buf(&mut data).await?;
            ensure!(length > 0, "closed while sending {path}");
            if let Some(answer) = parse(&data, false)?.pop() {
                return Ok(answer);
            }
        }
    }
}

/// The complete answers in `data`, with their bodies unpacked.
fn parse(mut data: &[u8], is_head: bool) -> Result<Vec<Answer<Vec<u8>>>> {
    let mut answers = Vec::new();
    while let Some(end) = data.windows(4).position(|bytes| bytes == b"\r\n\r\n") {
        let head = from_latin1(&data[..end]);
        let mut lines = head.split("\r\n");
        let status = lines.next().unwrap_or_default().to_owned();
        let header = |line: &str| Some((line.split_once(": ")?.0.to_lowercase(), line.split_once(": ")?.1.to_owned()));
        let mut headers: Vec<_> = lines.filter_map(header).collect();
        headers.sort();
        let mut answer = Answer { status, headers, body: Vec::new() };
        let length = if is_head { 0 } else { answer.header("content-length").parse().unwrap_or(0) };
        let rest = &data[end + 4..];
        let Some((body, rest)) = rest.split_at_checked(length) else {
            break;
        };
        if answer.header("content-encoding") == "gzip" {
            GzDecoder::new(body)
                .read_to_end(&mut answer.body)
                .or_else(|error| if is_head { Ok(0) } else { Err(error) })?;
        } else {
            answer.body = body.to_vec();
        }
        answers.push(answer);
        data = rest;
    }
    Ok(answers)
}

/// Hides what differs from run to run.
pub fn normalise(mut answers: Answers, is_static: bool, port: u16) -> Answers {
    let cookie = Regex::new(r"(QBT_SID_\d+=)[^;]+").expect("the pattern is valid");
    let date = Regex::new(r"expires=\w{3}, \d\d-\w{3}-\d{4} \d\d:\d\d:\d\d GMT").expect("the pattern is valid");
    for answer in &mut answers.answers {
        let is_file = is_static && answer.status.starts_with("HTTP/1.1 200");
        let is_packed = !answer.header("content-encoding").is_empty();
        for (name, value) in &mut answer.headers {
            match name.as_str() {
                "date" => "*".clone_into(value),
                "content-length" if is_file || is_packed => "*".clone_into(value),
                "set-cookie" => {
                    *value = date.replace(&cookie.replace(value, "$1*"), "expires=*").into_owned();
                }
                _ => {}
            }
            *value = value.replace(&port.to_string(), "{port}");
        }
        if is_file {
            "*".clone_into(&mut answer.body);
        }
    }
    answers
}
