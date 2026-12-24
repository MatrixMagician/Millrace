use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::thread;

use anyhow::{Context, Result};

/// The rest of the internet: trackers that answer in different ways, and torrents to download.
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
    let mut lines = BufReader::new(stream).lines();
    let request = lines.next().context("no request")??;
    for line in lines {
        if line?.is_empty() {
            break;
        }
    }
    let target = request.split(' ').nth(1).context("malformed request")?;
    let path = target.split('?').next().unwrap_or_default();
    let world = format!("http://{}", stream.local_addr()?);
    let Answer { status, headers, body } = match path.strip_prefix("/feeds/") {
        Some(name) => feed(&fixtures.join("feeds").join(name), &world),
        None => answer(path, fixtures),
    };
    let mut stream = stream;
    write!(stream, "HTTP/1.1 {status}\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n", body.len())?;
    Ok(stream.write_all(&body)?)
}

/// A feed, in which `{world}` stands for this server.
fn feed(path: &Path, world: &str) -> Answer {
    match fs::read(path) {
        Ok(bytes) => {
            // Not every feed is UTF-8.
            let body = String::from_utf8(bytes)
                .map_or_else(|error| error.into_bytes(), |text| text.replace("{world}", world).into_bytes());
            Answer { status: "200 OK", headers: "", body }
        }
        Err(_) => Answer { status: "404 Not Found", headers: "", body: Vec::new() },
    }
}

fn answer(path: &str, fixtures: &Path) -> Answer {
    let found = |body: &[u8]| Answer { status: "200 OK", headers: "", body: body.to_vec() };
    match path {
        // libtorrent only announces to trackers on this machine if the path starts like this.
        "/announce" => {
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
        _ => match fs::read(fixtures.join("torrents").join(path.trim_start_matches('/'))) {
            Ok(torrent) => found(&torrent),
            Err(_) => Answer { status: "404 Not Found", headers: "", body: Vec::new() },
        },
    }
}
