use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::{fs, thread};

use anyhow::{Context, Result, bail, ensure};

pub(crate) struct Request {
    pub path: String,
    pub query: String,
    /// The inclusive byte range of a `Range` header.
    pub range: Option<(u64, u64)>,
    close: bool,
}

/// Serves `respond` on a free loopback port until the process ends.
pub(crate) fn serve(respond: impl Fn(&Request) -> Result<Vec<u8>> + Send + Sync + 'static) -> Result<SocketAddr> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let address = listener.local_addr()?;
    let respond = Arc::new(respond);
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let respond = Arc::clone(&respond);
            // A peer that hangs up mid-request ends its own thread only.
            thread::spawn(move || answer(&stream, &*respond));
        }
    });
    Ok(address)
}

fn answer(stream: &TcpStream, respond: &dyn Fn(&Request) -> Result<Vec<u8>>) -> Result<()> {
    let mut reader = BufReader::new(stream);
    while let Some(request) = read_request(&mut reader)? {
        let (status, body) = match respond(&request) {
            Ok(body) if request.range.is_some() => ("206 Partial Content", body),
            Ok(body) => ("200 OK", body),
            Err(error) => ("404 Not Found", error.to_string().into_bytes()),
        };
        let mut writer = stream;
        write!(writer, "HTTP/1.1 {status}\r\nContent-Length: {}\r\n", body.len())?;
        if let Some((first, _)) = request.range {
            write!(writer, "Content-Range: bytes {first}-{}/*\r\n", first + body.len() as u64 - 1)?;
        }
        writer.write_all(b"\r\n")?;
        writer.write_all(&body)?;
        if request.close {
            break;
        }
    }
    Ok(())
}

fn read_request(reader: &mut impl BufRead) -> Result<Option<Request>> {
    let mut line = String::new();
    if reader.read_line(&mut line)? == 0 {
        return Ok(None);
    }
    let target = line.split(' ').nth(1).context("malformed request line")?;
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let (path, query) = (path.to_owned(), query.to_owned());
    let (mut range, mut close) = (None, false);
    loop {
        let mut header = String::new();
        reader.read_line(&mut header)?;
        let header = header.trim_end();
        if header.is_empty() {
            return Ok(Some(Request { path, query, range, close }));
        }
        let (name, value) = header.split_once(':').context("malformed header")?;
        if name.eq_ignore_ascii_case("connection") {
            close = value.trim().eq_ignore_ascii_case("close");
        } else if name.eq_ignore_ascii_case("range") {
            let (first, last) =
                value.trim().strip_prefix("bytes=").and_then(|value| value.split_once('-')).context("range")?;
            range = Some((first.parse()?, last.parse()?));
        }
    }
}

pub(crate) fn percent_decode(text: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();
    while let [first, tail @ ..] = rest {
        let escaped = tail.get(..2).filter(|_| *first == b'%').and_then(|digits| std::str::from_utf8(digits).ok());
        if let Some(byte) = escaped.and_then(|digits| u8::from_str_radix(digits, 16).ok()) {
            out.push(byte);
            rest = &tail[2..];
        } else {
            out.push(*first);
            rest = tail;
        }
    }
    out
}

/// A web seed for the files below one directory.
pub struct FileServer {
    pub url: String,
}

impl FileServer {
    pub fn start(root: PathBuf) -> Result<Self> {
        let address = serve(move |request| read_file(&root, request))?;
        Ok(Self { url: format!("http://{address}/") })
    }
}

fn read_file(root: &Path, request: &Request) -> Result<Vec<u8>> {
    let path = PathBuf::from(String::from_utf8(percent_decode(request.path.trim_start_matches('/')))?);
    ensure!(path.components().all(|part| matches!(part, Component::Normal(_))), "path leaves the root");
    let mut file = fs::File::open(root.join(path))?;
    let mut body = Vec::new();
    match request.range {
        Some((first, last)) if first <= last => {
            file.seek(SeekFrom::Start(first))?;
            file.take(last - first + 1).read_to_end(&mut body)?;
            ensure!(!body.is_empty(), "range starts after the end");
        }
        Some(_) => bail!("reversed range"),
        None => {
            file.read_to_end(&mut body)?;
        }
    }
    Ok(body)
}
