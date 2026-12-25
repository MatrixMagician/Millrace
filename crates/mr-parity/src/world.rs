use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::thread::{self, sleep};
use std::time::Duration;

use anyhow::{Context, Result};
use rustls::crypto::ring;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::{ServerConfig, ServerConnection, StreamOwned};

/// Where upstream looks for new versions of search plugins, on a server of GitHub.
const PLUGIN_INDEX: &str = "/qbittorrent/search-plugins/refs/heads/master/nova3/engines/";

/// The rest of the internet: trackers that answer in different ways, and torrents and search plugins to download.
/// It is a proxy too, and answers in the place of every server behind it.
pub struct World {
    listener: TcpListener,
    fixtures: PathBuf,
}

struct Answer {
    status: &'static str,
    headers: &'static str,
    body: Vec<u8>,
}

impl World {
    /// Port 0 selects a free one.
    pub fn bind(port: u16, fixtures: &Path) -> Result<Self> {
        Ok(Self { listener: TcpListener::bind(("127.0.0.1", port))?, fixtures: fixtures.to_owned() })
    }

    pub fn port(&self) -> Result<u16> {
        Ok(self.listener.local_addr()?.port())
    }

    /// Answers requests until the process ends.
    pub fn serve(self) {
        thread::spawn(move || {
            for stream in self.listener.incoming().flatten() {
                let fixtures = self.fixtures.clone();
                // A client that hangs up ends its own thread only.
                thread::spawn(move || serve(&stream, &fixtures));
            }
        });
    }
}

fn serve(stream: &TcpStream, fixtures: &Path) -> Result<()> {
    let world = format!("http://{}", stream.local_addr()?);
    let mut stream = stream;
    let target = read_request(&mut stream)?;
    let Some(_host) = target.strip_prefix("CONNECT ") else { return send(stream, &target, fixtures, &world) };
    stream.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n")?;
    let mut stream = StreamOwned::new(ServerConnection::new(tls(fixtures)?)?, stream);
    let target = read_request(&mut stream)?;
    send(&mut stream, &target, fixtures, &world)?;
    stream.conn.send_close_notify();
    Ok(stream.flush()?)
}

/// The path that is asked for, or `CONNECT` and a host.
fn read_request(stream: &mut impl Read) -> Result<String> {
    // Without a buffer, because what follows a `CONNECT` is for somebody else.
    let mut lines = BufReader::with_capacity(1, stream).lines();
    let request = lines.next().context("no request")??;
    for line in lines {
        if line?.is_empty() {
            break;
        }
    }
    let target = request.split(' ').nth(1).context("malformed request")?;
    if request.starts_with("CONNECT ") {
        return Ok(format!("CONNECT {target}"));
    }
    // A proxy gets the whole URL.
    let path = target.split_once("://").map_or(target, |(_, rest)| rest.find('/').map_or("/", |start| &rest[start..]));
    Ok(path.split('?').next().unwrap_or_default().to_owned())
}

#[expect(deprecated, reason = "ring has no post-quantum key exchange, and the licences of its rival are not allowed")]
fn tls(fixtures: &Path) -> Result<Arc<ServerConfig>> {
    let certificate = CertificateDer::from_pem_file(fixtures.join("ssl/certificate.pem"))?;
    let key = PrivateKeyDer::from_pem_file(fixtures.join("ssl/key.pem"))?;
    let builder = ServerConfig::builder_with_provider(Arc::new(ring::default_provider()));
    let builder = builder.with_safe_default_protocol_versions()?.with_no_client_auth();
    Ok(Arc::new(builder.with_single_cert(vec![certificate], key)?))
}

fn send(mut stream: impl Write, path: &str, fixtures: &Path, world: &str) -> Result<()> {
    let Answer { status, headers, body } = match path.strip_prefix("/feeds/") {
        Some(name) => feed(&fixtures.join("feeds").join(name), world),
        None => answer(path, fixtures),
    };
    write!(stream, "HTTP/1.1 {status}\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n", body.len())?;
    Ok(stream.write_all(&body)?)
}

/// A feed, in which `{world}` stands for this server and `{padding}` for spaces that take some milliseconds to read.
/// Upstream orders articles by the time at which it began to read the feed and by the time at which it had read it, and
/// the order varies if both are the same.
fn feed(path: &Path, world: &str) -> Answer {
    match fs::read(path) {
        Ok(bytes) => {
            // Not every feed is UTF-8.
            let fill = |text: String| text.replace("{world}", world).replace("{padding}", &" ".repeat(1 << 20));
            let body = String::from_utf8(bytes).map_or_else(|error| error.into_bytes(), |text| fill(text).into_bytes());
            Answer { status: "200 OK", headers: "", body }
        }
        Err(_) => Answer { status: "404 Not Found", headers: "", body: Vec::new() },
    }
}

fn answer(path: &str, fixtures: &Path) -> Answer {
    let found = |body: &[u8]| Answer { status: "200 OK", headers: "", body: body.to_vec() };
    match path {
        // libtorrent only announces to trackers on this machine if the path starts like this.
        "/announce" | "/announce-later" => {
            // Upstream can lose an answer that comes while it handles what another tracker said, and then shows
            // this one as updating until the next announcement.
            if path == "/announce-later" {
                sleep(Duration::from_millis(200));
            }
            found(b"d8:completei3e10:downloadedi7e10:incompletei2e8:intervali1800e12:min intervali900e5:peers0:e")
        }
        "/announce-with-warning" => {
            found(b"d8:completei1e10:incompletei0e8:intervali1800e5:peers0:15:warning message9:Slow downe")
        }
        "/announce-refused" => found(b"d14:failure reason22:This torrent is bannede"),
        "/trackers.txt" => found(b"http://127.0.0.1:9/announce-a\n\nhttp://127.0.0.1:9/announce-b\n"),
        "/broken.torrent" => found(b"This is not a torrent"),
        "/magnet" => Answer {
            status: "302 Found",
            headers: "Location: magnet:?xt=urn:btih:1111111111111111111111111111111111111111&dn=redirected\r\n",
            body: Vec::new(),
        },
        _ => match fs::read(file(path, fixtures)) {
            Ok(content) => found(&content),
            Err(_) => Answer { status: "404 Not Found", headers: "", body: Vec::new() },
        },
    }
}

fn file(path: &str, fixtures: &Path) -> PathBuf {
    let (folder, name) = if let Some(name) = path.strip_prefix(PLUGIN_INDEX) {
        ("search/updates", name)
    } else if let Some(name) = path.strip_prefix("/search/") {
        ("search", name)
    } else {
        ("torrents", path)
    };
    let parts = Path::new(name).components().filter(|part| matches!(part, Component::Normal(_)));
    fixtures.join(folder).join(parts.collect::<PathBuf>())
}
